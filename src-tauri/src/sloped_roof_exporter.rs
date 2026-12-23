// 普通建物・堅ろう建物・無壁舎のすべてに地形グリッド（terrain_grid.json）からの底面高さ自動補間を組み込んだ sloped_roof_exporter.rs の完全版コード
use geojson::{Feature, GeoJson, Geometry, JsonObject, JsonValue, Value};
use serde::Deserialize;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

/// 3Dメッシュの面種別（CityGMLの意味付け・COLLADAの色分けに使用）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceKind {
    Roof,   // 傾斜屋根・陸屋根の上面
    Wall,   // 外壁・妻壁
    Ground, // 底面
}

/// 3Dポリゴン1枚（3頂点または4頂点）
#[derive(Debug, Clone)]
struct Face3D {
    vertices: Vec<[f64; 3]>,
    kind: SurfaceKind,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LandUseRule {
    pub name: String,
    pub enabled: bool,
    pub color: String,
}

/// 1つの建物（または四角形ユニット）の3Dソリッドと属性
struct BuildingSolid {
    id: String,
    category: String,
    land_use: Option<String>,
    base_elevation: f64,
    eave_height: f64,
    floors: i32,
    roof_type_label: String,
    faces: Vec<Face3D>,
}

/// IFCのIfcPropertySet出力用属性
pub struct BuildingAttributes {
    pub building_id: String,
    pub category: String,
    pub land_use: Option<String>,
    pub elevation: f64,
    pub floors: i32,
    pub height: f64,
    pub roof_type: String,
}

/// 用途地域フィルタ判定（出力対象なら true）
fn is_land_use_allowed(
    land_use: &Option<String>,
    rules_map: &HashMap<String, &LandUseRule>,
    include_unassigned: bool,
) -> bool {
    match land_use {
        Some(lu_name) => {
            if let Some(rule) = rules_map.get(lu_name.trim()) {
                rule.enabled
            } else {
                // ルール一覧にない名称は未設定扱いと同じ基準で判定
                include_unassigned
            }
        }
        None => include_unassigned,
    }
}

/// "#RRGGBB" を 0.0〜1.0 の RGB 配列に変換
fn parse_hex_color(hex: &str) -> [f64; 3] {
    let cleaned = hex.trim().trim_start_matches('#');
    if cleaned.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&cleaned[0..2], 16),
            u8::from_str_radix(&cleaned[2..4], 16),
            u8::from_str_radix(&cleaned[4..6], 16),
        ) {
            return  [r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0];
        }
    }
    [0.85, 0.85, 0.85]
}

/// IFC STEP文字列用エスケープ（シングルクォートのエスケープと非ASCII文字の\X2\...\X0\変換）
fn encode_ifc_string(s: &str) -> String {
    let mut out = String::new();
    let mut non_ascii_buf = String::new();

    let flush_non_ascii = |buf: &mut String, target: &mut String| {
        if !buf.is_empty() {
            target.push_str("\\X2\\");
            for u in buf.encode_utf16() {
                target.push_str(&format!("{:04X}", u));
            }
            target.push_str("\\X0\\");
            buf.clear();
        }
    };

    for ch in s.chars() {
        if ch.is_ascii() {
            flush_non_ascii(&mut non_ascii_buf, &mut out);
            if ch == '\'' {
                out.push_str("''");
            } else if ch == '\\' {
                out.push_str("\\\\");
            } else {
                out.push(ch);
            }
        } else {
            non_ascii_buf.push(ch);
        }
    }
    flush_non_ascii(&mut non_ascii_buf, &mut out);
    out
}

/// 傾斜屋根ありルート（CityGML / IFC / COLLADA）のメインエントリポイント
#[allow(clippy::too_many_arguments)]
pub fn export_sloped_roof_3d(
    app_data_dir: &Path,
    save_path: &str,
    format: &str,
    epsg_code: &str,
    roof_type: &str,
    roof_slope_ratio: f64,
    enable_land_use_color: bool,
    include_unassigned_land_use: bool,
    land_use_rules: &[LandUseRule],
    include_terrain: bool,
    terrain_color: &str,
) -> Result<String, String> {
    let quads_path = app_data_dir.join("futsu_quads.geojson");
    if !quads_path.exists() {
        return Err(
            "普通建物の四角形分割ファイル（futsu_quads.geojson）が見つかりません。先に「普通建物を四角形に分割」を実行してください。"
                .to_string(),
        );
    }

    let mut solids: Vec<BuildingSolid> = Vec::new();

    // 地形グリッドが生成済みであれば読み込む（標高未設定建物の自動接地に使用）
    let terrain_grid = crate::terrain_builder::load_terrain_grid(app_data_dir)?;

    // 1. 普通建物（futsu_quads.geojson）を読み込み、選択された屋根タイプで立体化
    solids.extend(load_futsu_quads_with_sloped_roof(
        &quads_path,
        roof_type,
        roof_slope_ratio,
        terrain_grid.as_ref(),
    )?);

    // 2. 堅ろう建物（*_kenrou.geojson）を読み込み、陸屋根で立体化
    if let Some(kenrou_path) = find_latest_file_with_suffix(app_data_dir, "_kenrou.geojson")? {
        solids.extend(load_flat_buildings(
            &kenrou_path,
            "堅ろう建物",
            terrain_grid.as_ref(),
        )?);
    }

    // 3. 無壁舎（*_muhekisha.geojson）を読み込み、陸屋根で立体化
    if let Some(muhekisha_path) = find_latest_file_with_suffix(app_data_dir, "_muhekisha.geojson")? {
        solids.extend(load_flat_buildings(
            &muhekisha_path,
            "無壁舎",
            terrain_grid.as_ref(),
        )?);
    }

    if solids.is_empty() {
        return Err("出力対象の建物データが見つませんでした。".to_string());
    }

    // 出力前に用途地域フィルタを適用する
    let rules_map: HashMap<String, &LandUseRule> = land_use_rules
        .iter()
        .map(|r| (r.name.trim().to_string(), r))
        .collect();

    solids.retain(|s| is_land_use_allowed(&s.land_use, &rules_map, include_unassigned_land_use));

    if solids.is_empty() {
        return Err("フィルタ条件に一致する出力対象の建物がありません。".to_string());
    }

    // 地形メッシュの読み込み（有効時のみ）
    let terrain_tris = if include_terrain {
        crate::terrain_builder::load_terrain_triangles(app_data_dir)?
    } else {
        None
    };

    let out_path = Path::new(save_path);
    match format {
       "dae" => write_collada(
            &solids,
            out_path,
            enable_land_use_color,
            &rules_map,
            terrain_tris.as_deref(),
            terrain_color,
        )?,
        "gml" => write_citygml(&solids, out_path, epsg_code, terrain_tris.as_deref())?,
        "ifc" => write_ifc(
            &solids,
            out_path,
            enable_land_use_color,
            &rules_map,
            terrain_tris.as_deref(),
            terrain_color,
        )?,
        _ => return Err(format!("未対応の出力形式です: {}", format)),
    }

    let terrain_msg = match &terrain_tris {
        Some(tris) => format!(" / 地形: {} 三角形", tris.len()),
        None => String::new(),
    };

    Ok(format!(
        "{} 形式で3Dモデルを出力しました（{} ユニット / 屋根: {}{}）",
        format.to_uppercase(),
        solids.len(),
        roof_type,
        terrain_msg
    ))
}

/// 指定サフィックスを持つ最新ファイルを検索
fn find_latest_file_with_suffix(dir: &Path, suffix: &str) -> Result<Option<PathBuf>, String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("フォルダを開けません ({:?}): {}", dir, e))?;

    let latest = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|name| name.ends_with(suffix))
                    .unwrap_or(false)
        })
        .max_by_key(|p| {
            p.metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        });

    Ok(latest)
}

/// futsu_quads.geojson の各四角形から、指定された屋根形状付きの3Dソリッドを生成する
fn load_futsu_quads_with_sloped_roof(
    path: &Path,
    roof_type: &str,
    roof_slope_ratio: f64,
    terrain_grid: Option<&crate::terrain_builder::TerrainGridData>,
) -> Result<Vec<BuildingSolid>, String> {
    let content = fs::read_to_string(path)
        .map_err(|e| format!("futsu_quads.geojson 読み込みエラー: {}", e))?;
    let geojson: GeoJson = content
        .parse()
        .map_err(|e| format!("GeoJSONパースエラー: {}", e))?;

    let mut result = Vec::new();
    if let GeoJson::FeatureCollection(fc) = geojson {
        for (idx, feature) in fc.features.iter().enumerate() {
            if let Some(solid) = build_quad_solid_with_roof(
                feature,
                idx,
                roof_type,
                roof_slope_ratio,
                terrain_grid,
            ) {
                result.push(solid);
            }
        }
    }
    Ok(result)
}

fn build_quad_solid_with_roof(
    feature: &Feature,
    idx: usize,
    roof_type: &str,
    roof_slope_ratio: f64,
    terrain_grid: Option<&crate::terrain_builder::TerrainGridData>,
) -> Option<BuildingSolid> {
    let geom = feature.geometry.as_ref()?;
    let rings = match &geom.value {
        Value::Polygon(r) => r,
        _ => return None,
    };
    let ext = rings.first()?;
    if ext.len() < 4 {
        return None;
    }

    // 四角形の4頂点を反時計回り（CCW）に揃える
    let mut pts = [
        [ext[0][0], ext[0][1]],
        [ext[1][0], ext[1][1]],
        [ext[2][0], ext[2][1]],
        [ext[3][0], ext[3][1]],
    ];
    let signed_area = (pts[1][0] - pts[0][0]) * (pts[2][1] - pts[0][1])
        - (pts[1][1] - pts[0][1]) * (pts[2][0] - pts[0][0]);
    if signed_area < 0.0 {
        pts.reverse();
    }

    // 長辺が必ず辺 0-1 および辺 2-3 になるよう頂点順序を回転して正規化
    let len01 = dist2d(pts[0], pts[1]);
    let len12 = dist2d(pts[1], pts[2]);
    if len12 > len01 {
        pts.rotate_left(1);
    }
    let long_len = dist2d(pts[0], pts[1]);
    let short_len = dist2d(pts[1], pts[2]);

    // 標高属性があれば優先し、無ければ地形グリッドから自動接地
    let base_z = extract_number(&feature.properties, &["標高", "elevation"])
        .or_else(|| terrain_grid.and_then(|g| g.sample_footprint_ground_z(&pts)))
        .unwrap_or(0.0);

    let category: String = extract_string(&feature.properties, &["種別", "building_category"])
        .unwrap_or_else(|| "普通建物".to_string());
    let eave_h = determine_height(&feature.properties, &category);
    let floors = determine_floors(&feature.properties, &category);
    let eave_z = base_z + eave_h;

    let base_id = extract_string(&feature.properties, &["id", "fid"])
        .unwrap_or_else(|| format!("futsu_{}", idx));
    let quad_id = extract_number(&feature.properties, &["quad_id"])
        .map(|q| format!("_q{}", q as usize))
        .unwrap_or_default();
    let id = format!("{}{}", base_id, quad_id);
    let land_use = extract_string(&feature.properties, &["用途地域"]);

    let slope = roof_slope_ratio.clamp(0.05, 1.0);
    let ridge_size = (short_len * slope).clamp(0.5, 5.0);
    let ridge_z = eave_z + ridge_size;

    let roof_type_label = match roof_type {
        "hip" => "寄棟",
        "shed" => "片流れ",
        "flat" => "陸屋根",
        _ => "切妻",
    }
    .to_string();

    // 底面4点 (b0..b3)、軒先4点 (e0..e3)
    let b0 = [pts[0][0], pts[0][1], base_z];
    let b1 = [pts[1][0], pts[1][1], base_z];
    let b2 = [pts[2][0], pts[2][1], base_z];
    let b3 = [pts[3][0], pts[3][1], base_z];

    let e0 = [pts[0][0], pts[0][1], eave_z];
    let e1 = [pts[1][0], pts[1][1], eave_z];
    let e2 = [pts[2][0], pts[2][1], eave_z];
    let e3 = [pts[3][0], pts[3][1], eave_z];

    let mut faces = Vec::with_capacity(9);

    // 共通底面（下向き法線）
    faces.push(Face3D {
        vertices: vec![b0, b3, b2, b1],
        kind: SurfaceKind::Ground,
    });

    match roof_type {
        "hip" => {
            let m_left = midpoint(pts[3], pts[0]);
            let m_right = midpoint(pts[1], pts[2]);
            let inset = (short_len * 0.5).min(long_len * 0.35);
            let t = if long_len > 1e-6 { inset / long_len } else { 0.25 };

            let ridge_a = lerp2d(m_left, m_right, t);
            let ridge_b = lerp2d(m_right, m_left, t);
            let r0 = [ridge_a[0], ridge_a[1], ridge_z];
            let r1 = [ridge_b[0], ridge_b[1], ridge_z];

            faces.push(Face3D { vertices: vec![b0, b1, e1, e0], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![b1, b2, e2, e1], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![b2, b3, e3, e2], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![b3, b0, e0, e3], kind: SurfaceKind::Wall });

            faces.push(Face3D { vertices: vec![e0, e1, r1, r0], kind: SurfaceKind::Roof });
            faces.push(Face3D { vertices: vec![e2, e3, r0, r1], kind: SurfaceKind::Roof });
            faces.push(Face3D { vertices: vec![e1, e2, r1], kind: SurfaceKind::Roof });
            faces.push(Face3D { vertices: vec![e3, e0, r0], kind: SurfaceKind::Roof });
        }
        "shed" => {
            let h2 = [pts[2][0], pts[2][1], ridge_z];
            let h3 = [pts[3][0], pts[3][1], ridge_z];

            faces.push(Face3D { vertices: vec![b0, b1, e1, e0], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![b1, b2, h2, e1], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![b2, b3, h3, h2], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![b3, b0, e0, h3], kind: SurfaceKind::Wall });

            faces.push(Face3D { vertices: vec![e0, e1, h2, h3], kind: SurfaceKind::Roof });
        }
        "flat" => {
            faces.push(Face3D { vertices: vec![b0, b1, e1, e0], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![b1, b2, e2, e1], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![b2, b3, e3, e2], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![b3, b0, e0, e3], kind: SurfaceKind::Wall });

            faces.push(Face3D { vertices: vec![e0, e1, e2, e3], kind: SurfaceKind::Roof });
        }
        _ => {
            let ridge_a = midpoint(pts[3], pts[0]);
            let ridge_b = midpoint(pts[1], pts[2]);
            let r0 = [ridge_a[0], ridge_a[1], ridge_z];
            let r1 = [ridge_b[0], ridge_b[1], ridge_z];

            faces.push(Face3D { vertices: vec![b0, b1, e1, e0], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![b1, b2, e2, e1], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![b2, b3, e3, e2], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![b3, b0, e0, e3], kind: SurfaceKind::Wall });

            faces.push(Face3D { vertices: vec![e0, e1, r1, r0], kind: SurfaceKind::Roof });
            faces.push(Face3D { vertices: vec![e2, e3, r0, r1], kind: SurfaceKind::Roof });
            faces.push(Face3D { vertices: vec![e1, e2, r1], kind: SurfaceKind::Wall });
            faces.push(Face3D { vertices: vec![e3, e0, r0], kind: SurfaceKind::Wall });
        }
    }

    Some(BuildingSolid {
        id,
        category,
        land_use,
        base_elevation: base_z,
        eave_height: eave_h,
        floors,
        roof_type_label,
        faces,
    })
}

/// 堅ろう建物・無壁舎ファイルを読み込み、陸屋根の3Dソリッドを生成する
fn load_flat_buildings(
    path: &Path,
    default_category: &str,
    terrain_grid: Option<&crate::terrain_builder::TerrainGridData>,
) -> Result<Vec<BuildingSolid>, String> {
    let content = fs::read_to_string(path)
        .map_err(|e| format!("ファイル読み込みエラー ({:?}): {}", path, e))?;
    let geojson: GeoJson = content
        .parse()
        .map_err(|e| format!("GeoJSONパースエラー ({:?}): {}", path, e))?;

    let mut result = Vec::new();
    if let GeoJson::FeatureCollection(fc) = geojson {
        for (idx, feature) in fc.features.iter().enumerate() {
            if let Some(geom) = &feature.geometry {
                let prop_elev = extract_number(&feature.properties, &["標高", "elevation"]);
                let category = extract_string(&feature.properties, &["種別", "building_category"])
                    .unwrap_or_else(|| default_category.to_string());
                let height = determine_height(&feature.properties, &category);
                let floors = determine_floors(&feature.properties, &category);
                let id = extract_string(&feature.properties, &["id", "fid"])
                    .unwrap_or_else(|| format!("{}_{}", default_category, idx));
                let land_use = extract_string(&feature.properties, &["用途地域"]);

                let polys = extract_polygon_rings(geom);
                for (p_idx, rings) in polys.iter().enumerate() {
                    // 標高属性があれば優先し、無ければ地形グリッドから外周フットプリントの最低標高で自動接地
                    let base_z = prop_elev
                        .or_else(|| {
                            rings.first().and_then(|ext| {
                                terrain_grid.and_then(|g| g.sample_footprint_ground_z(ext))
                            })
                        })
                        .unwrap_or(0.0);

                    if let Some(faces) = build_flat_roof_faces(rings, base_z, base_z + height) {
                        let solid_id = if polys.len() > 1 {
                            format!("{}_p{}", id, p_idx)
                        } else {
                            id.clone()
                        };
                        result.push(BuildingSolid {
                            id: solid_id,
                            category: category.clone(),
                            land_use: land_use.clone(),
                            base_elevation: base_z,
                            eave_height: height,
                            floors,
                            roof_type_label: "陸屋根".to_string(),
                            faces,
                        });
                    }
                }
            }
        }
    }
    Ok(result)
}

/// 陸屋根建物の面（上面・底面を三角形分割、側面を四角形）を生成
fn build_flat_roof_faces(rings: &[Vec<[f64; 2]>], z0: f64, z1: f64) -> Option<Vec<Face3D>> {
    let ext = rings.first()?;
    if ext.len() < 3 {
        return None;
    }

    let mut flat_coords = Vec::new();
    let mut all_pts = Vec::new();
    let mut hole_indices = Vec::new();

    for p in ext {
        all_pts.push(*p);
        flat_coords.push(p[0]);
        flat_coords.push(p[1]);
    }
    for hole in rings.iter().skip(1) {
        if hole.len() >= 3 {
            hole_indices.push(all_pts.len());
            for p in hole {
                all_pts.push(*p);
                flat_coords.push(p[0]);
                flat_coords.push(p[1]);
            }
        }
    }

    let tri_indices = earcutr::earcut(&flat_coords, &hole_indices, 2).ok()?;
    let mut faces = Vec::new();

    // 1. 上面・底面（三角形）
    for chunk in tri_indices.chunks_exact(3) {
        let a = all_pts[chunk[0]];
        let mut b = all_pts[chunk[1]];
        let mut c = all_pts[chunk[2]];
        let cross = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if cross < 0.0 {
            std::mem::swap(&mut b, &mut c);
        }

        // 上面 (+Z)
        faces.push(Face3D {
            vertices: vec![[a[0], a[1], z1], [b[0], b[1], z1], [c[0], c[1], z1]],
            kind: SurfaceKind::Roof,
        });
        // 底面 (-Z)
        faces.push(Face3D {
            vertices: vec![[a[0], a[1], z0], [c[0], c[1], z0], [b[0], b[1], z0]],
            kind: SurfaceKind::Ground,
        });
    }

    // 2. 側面（外周はCCW、内周の穴はCWにして外側法線にする）
    for (r_idx, ring) in rings.iter().enumerate() {
        if ring.len() < 3 {
            continue;
        }
        let mut ordered = ring.clone();
        let area = polygon_signed_area(&ordered);
        if r_idx == 0 && area < 0.0 {
            ordered.reverse();
        } else if r_idx > 0 && area > 0.0 {
            ordered.reverse();
        }

        for i in 0..ordered.len() {
            let p0 = ordered[i];
            let p1 = ordered[(i + 1) % ordered.len()];
            faces.push(Face3D {
                vertices: vec![
                    [p0[0], p0[1], z0],
                    [p1[0], p1[1], z0],
                    [p1[0], p1[1], z1],
                    [p0[0], p0[1], z1],
                ],
                kind: SurfaceKind::Wall,
            });
        }
    }

    Some(faces)
}

// =======================================================================
// 1. COLLADA (.dae) 出力（建物 + 地形メッシュ対応）
// =======================================================================
fn write_collada(
    solids: &[BuildingSolid],
    output_path: &Path,
    enable_land_use_color: bool,
    rules_map: &HashMap<String, &LandUseRule>,
    terrain_tris: Option<&[[[f64; 3]; 3]]>,
    terrain_color: &str,
) -> Result<(), String> {
    let (min_x, min_y) = compute_min_xy_with_terrain(solids, terrain_tris);
    let file = File::create(output_path)
        .map_err(|e| format!("COLLADAファイル作成エラー ({:?}): {}", output_path, e))?;
    let mut w = BufWriter::new(file);
    let [tr, tg, tb] = parse_hex_color(terrain_color);

    // 1. XMLヘッダと <library_effects>
    writeln!(
        w,
        r##"<?xml version="1.0" encoding="utf-8"?>
<COLLADA xmlns="http://collada.org" version="1.4.1">
  <asset>
    <contributor>
      <authoring_tool>3D City Model Tool</authoring_tool>
      <comments>Local Origin Offset: X={:.4}, Y={:.4}, Z=0.0000</comments>
    </contributor>
    <unit name="meter" meter="1"/>
    <up_axis>Z_UP</up_axis>
  </asset>
  <library_effects>
    <effect id="mat-roof-fx"><profile_COMMON><technique sid="common"><lambert><diffuse><color>0.75 0.25 0.20 1.0</color></diffuse></lambert></technique></profile_COMMON></effect>
    <effect id="mat-wall-fx"><profile_COMMON><technique sid="common"><lambert><diffuse><color>0.92 0.90 0.85 1.0</color></diffuse></lambert></technique></profile_COMMON></effect>
    <effect id="mat-ground-fx"><profile_COMMON><technique sid="common"><lambert><diffuse><color>0.40 0.40 0.40 1.0</color></diffuse></lambert></technique></profile_COMMON></effect>
    <effect id="mat-terrain-fx"><profile_COMMON><technique sid="common"><lambert><diffuse><color>{:.4} {:.4} {:.4} 1.0</color></diffuse></lambert></technique></profile_COMMON></effect>"##,
        min_x, min_y, tr, tg, tb
    )
    .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;

    let mut lu_mat_ids: HashMap<String, String> = HashMap::new();
    let mut sorted_rules: Vec<(&String, &&LandUseRule)> = rules_map.iter().collect();
    sorted_rules.sort_by_key(|(name, _)| *name);

    if enable_land_use_color {
        for (i, (lu_name, rule)) in sorted_rules.iter().enumerate() {
            let [r, g, b] = parse_hex_color(&rule.color);
            let fx_id = format!("mat-lu-{}-fx", i);
            let mat_id = format!("mat-lu-{}", i);
            lu_mat_ids.insert((*lu_name).clone(), mat_id);

            writeln!(
                w,
                r##"    <effect id="{}"><profile_COMMON><technique sid="common"><lambert><diffuse><color>{:.4} {:.4} {:.4} 1.0</color></diffuse></lambert></technique></profile_COMMON></effect>"##,
                fx_id, r, g, b
            )
            .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;
        }
    }

    // 2. <library_materials>
    writeln!(
        w,
        r##"  </library_effects>
  <library_materials>
    <material id="mat-roof" name="RoofMaterial"><instance_effect url="#mat-roof-fx"/></material>
    <material id="mat-wall" name="WallMaterial"><instance_effect url="#mat-wall-fx"/></material>
    <material id="mat-ground" name="GroundMaterial"><instance_effect url="#mat-ground-fx"/></material>
    <material id="mat-terrain" name="TerrainMaterial"><instance_effect url="#mat-terrain-fx"/></material>"##
    )
    .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;

    // 3. 用途地域ごとのマテリアル定義を <library_materials> 内に書き出し
    if enable_land_use_color {
        for (i, (lu_name, _)) in sorted_rules.iter().enumerate() {
            let fx_id = format!("mat-lu-{}-fx", i);
            let mat_id = format!("mat-lu-{}", i);
            writeln!(
                w,
                r##"    <material id="{}" name="{}"><instance_effect url="#{}"/></material>"##,
                mat_id,
                xml_escape(lu_name),
                fx_id
            )
            .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;
        }
    }

    // 3. <library_geometries>（建物群）
    writeln!(w, "  </library_materials>\n  <library_geometries>")
        .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;

    // ジオメトリ出力
    for (idx, solid) in solids.iter().enumerate() {
        let geom_id = format!("geom-{}", idx);
        let pos_id = format!("{}-positions", geom_id);
        let arr_id = format!("{}-array", pos_id);

        let mut coords = Vec::new();
        let mut roof_tris = Vec::new();
        let mut wall_tris = Vec::new();
        let mut ground_tris = Vec::new();

        for face in &solid.faces {
            let base_v = coords.len();
            for v in &face.vertices {
                coords.push([v[0] - min_x, v[1] - min_y, v[2]]);
            }
            for t in 1..(face.vertices.len() - 1) {
                let tri = [base_v, base_v + t, base_v + t + 1];
                match face.kind {
                    SurfaceKind::Roof => roof_tris.push(tri),
                    SurfaceKind::Wall => wall_tris.push(tri),
                    SurfaceKind::Ground => ground_tris.push(tri),
                }
            }
        }

        writeln!(
            w,
            r##"    <geometry id="{}" name="{}">
      <mesh>
        <source id="{}">
          <float_array id="{}" count="{}">"##,
            geom_id,
            xml_escape(&solid.id),
            pos_id,
            arr_id,
            coords.len() * 3
        )
        .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;

        for c in &coords {
            write!(w, "{:.4} {:.4} {:.4} ", c[0], c[1], c[2])
                .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;
        }

        writeln!(
            w,
            r##"</float_array>
          <technique_common>
            <accessor source="#{}" count="{}" stride="3">
              <param name="X" type="float"/><param name="Y" type="float"/><param name="Z" type="float"/>
            </accessor>
          </technique_common>
        </source>
        <vertices id="{}-vertices"><input semantic="POSITION" source="#{}"/></vertices>"##,
            arr_id,
            coords.len(),
            geom_id,
            pos_id
        )
        .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;

        for (mat_sym, tris) in [
            ("mat-roof", &roof_tris),
            ("mat-wall", &wall_tris),
            ("mat-ground", &ground_tris),
        ] {
            if !tris.is_empty() {
                writeln!(
                    w,
                    r##"        <triangles material="{}" count="{}">
          <input semantic="VERTEX" source="#{}-vertices" offset="0"/>
          <p>"##,
                    mat_sym,
                    tris.len(),
                    geom_id
                )
                .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;
                for t in tris {
                    write!(w, "{} {} {} ", t[0], t[1], t[2])
                        .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;
                }
                writeln!(w, "</p>\n        </triangles>")
                    .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;
            }
        }

        writeln!(w, "      </mesh>\n    </geometry>")
            .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;
    }

    // 4. 地形ジオメトリ（geom-terrain）出力
    if let Some(tris) = terrain_tris {
        let vertex_count = tris.len() * 3;
        writeln!(
            w,
            r##"    <geometry id="geom-terrain" name="Terrain">
      <mesh>
        <source id="geom-terrain-positions">
          <float_array id="geom-terrain-positions-array" count="{}">"##,
            vertex_count * 3
        )
        .map_err(|e| format!("COLLADA地形書き込みエラー: {}", e))?;

        for tri in tris {
            for v in tri {
                write!(w, "{:.4} {:.4} {:.4} ", v[0] - min_x, v[1] - min_y, v[2])
                    .map_err(|e| format!("COLLADA地形書き込みエラー: {}", e))?;
            }
        }

        writeln!(
            w,
            r##"</float_array>
          <technique_common>
            <accessor source="#geom-terrain-positions-array" count="{}" stride="3">
              <param name="X" type="float"/><param name="Y" type="float"/><param name="Z" type="float"/>
            </accessor>
          </technique_common>
        </source>
        <vertices id="geom-terrain-vertices"><input semantic="POSITION" source="#geom-terrain-positions"/></vertices>
        <triangles material="mat-terrain" count="{}">
          <input semantic="VERTEX" source="#geom-terrain-vertices" offset="0"/>
          <p>"##,
            vertex_count,
            tris.len()
        )
        .map_err(|e| format!("COLLADA地形書き込みエラー: {}", e))?;

        for i in 0..vertex_count {
            write!(w, "{} ", i).map_err(|e| format!("COLLADA地形書き込みエラー: {}", e))?;
        }

        writeln!(w, "</p>\n        </triangles>\n      </mesh>\n    </geometry>")
            .map_err(|e| format!("COLLADA地形書き込みエラー: {}", e))?;
    }

    // 5. <library_visual_scenes>（建物ノード + 地形ノード）
    writeln!(
        w,
        r##"  </library_geometries>
  <library_visual_scenes>
    <visual_scene id="Scene" name="Scene">"##
    )
    .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;

    for (idx, solid) in solids.iter().enumerate() {
        let lu_mat_target = if enable_land_use_color {
            solid
                .land_use
                .as_ref()
                .and_then(|lu| lu_mat_ids.get(lu.trim()))
                .map(|id| format!("#{}", id))
        } else {
            None
        };

        let roof_target = lu_mat_target.as_deref().unwrap_or("#mat-roof");
        let wall_target = lu_mat_target.as_deref().unwrap_or("#mat-wall");

        writeln!(
            w,
            r##"      <node id="node-{}" name="{}" type="NODE">
        <instance_geometry url="#geom-{}">
          <bind_material>
            <technique_common>
              <instance_material symbol="mat-roof" target="{}"/>
              <instance_material symbol="mat-wall" target="{}"/>
              <instance_material symbol="mat-ground" target="#mat-ground"/>
            </technique_common>
          </bind_material>
        </instance_geometry>
      </node>"##,
            idx,
            xml_escape(&solid.id),
            idx,
            roof_target,
            wall_target
        )
        .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;
    }

    if terrain_tris.is_some() {
        writeln!(
            w,
            r##"      <node id="node-terrain" name="Terrain" type="NODE">
        <instance_geometry url="#geom-terrain">
          <bind_material>
            <technique_common>
              <instance_material symbol="mat-terrain" target="#mat-terrain"/>
            </technique_common>
          </bind_material>
        </instance_geometry>
      </node>"##
        )
        .map_err(|e| format!("COLLADA地形書き込みエラー: {}", e))?;
    }

    writeln!(
        w,
        r##"    </visual_scene>
  </library_visual_scenes>
  <scene>
    <instance_visual_scene url="#Scene"/>
  </scene>
</COLLADA>"##
    )
    .map_err(|e| format!("COLLADA書き込みエラー: {}", e))?;

    w.flush().map_err(|e| format!("フラッシュエラー: {}", e))?;
    Ok(())
}
// =======================================================================
// 2. CityGML 2.0 (.gml) 出力（建物 + dem:ReliefFeature 地形対応）
// =======================================================================
fn write_citygml(
    solids: &[BuildingSolid],
    output_path: &Path,
    epsg_code: &str,
    terrain_tris: Option<&[[[f64; 3]; 3]]>,
) -> Result<(), String> {
    let file = File::create(output_path)
        .map_err(|e| format!("CityGMLファイル作成エラー ({:?}): {}", output_path, e))?;
    let mut w = BufWriter::new(file);
    let epsg_num = epsg_code.trim_start_matches("EPSG:");
    let srs_name = format!("urn:ogc:def:crs:EPSG::{}", epsg_num);

    writeln!(
        w,
        r#"<?xml version="1.0" encoding="utf-8"?>
<core:CityModel xmlns:core="http://opengis.net" xmlns:bldg="http://opengis.net" xmlns:dem="http://opengis.net" xmlns:gml="http://opengis.net" xmlns:gen="http://opengis.net" xmlns:xlink="http://w3.org">"#
    )
    .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
    writeln!(w, "  <gml:name>3D City Model</gml:name>")
        .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
    writeln!(
        w,
        "  <gml:boundedBy><gml:Envelope srsName=\"{}\" srsDimension=\"3\"/></gml:boundedBy>",
        srs_name
    )
    .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;

    // 1. 建物オブジェクト出力
    for (idx, solid) in solids.iter().enumerate() {
        let gml_id = format!("bldg_{}_{}", idx, sanitize_gml_id(&solid.id));
        writeln!(w, "  <core:cityObjectMember>")
            .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
        writeln!(w, "    <bldg:Building gml:id=\"{}\">", gml_id)
            .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
        writeln!(w, "      <gml:name>{}</gml:name>", xml_escape(&solid.id))
            .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
        writeln!(
            w,
            r#"      <gen:stringAttribute name="種別"><gen:value>{}</gen:value></gen:stringAttribute>"#,
            xml_escape(&solid.category)
        )
        .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
        if let Some(lu) = &solid.land_use {
            writeln!(
                w,
                r#"      <gen:stringAttribute name="用途地域"><gen:value>{}</gen:value></gen:stringAttribute>"#,
                xml_escape(lu)
            )
            .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
        }
        writeln!(
            w,
            r#"      <bldg:measuredHeight uom="m">{:.2}</bldg:measuredHeight>"#,
            solid.eave_height
        )
        .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
        writeln!(w, "      <bldg:lod2Solid><gml:Solid><gml:exterior><gml:CompositeSurface>")
            .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;

        for (f_idx, face) in solid.faces.iter().enumerate() {
            let poly_id = format!("{}poly{}", gml_id, f_idx);
            writeln!(
                w,
                "        <gml:surfaceMember><gml:Polygon gml:id=\"{}\"><gml:exterior><gml:LinearRing>",
                poly_id
            )
            .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
            write!(w, "          <gml:posList srsDimension=\"3\">")
                .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
            for v in &face.vertices {
                write!(w, "{:.4} {:.4} {:.4} ", v[0], v[1], v[2])
                    .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
            }
            if let Some(first) = face.vertices.first() {
                write!(w, "{:.4} {:.4} {:.4}", first[0], first[1], first[2])
                    .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
            }
            writeln!(w, "</gml:posList>")
                .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
            writeln!(
                w,
                "        </gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember>"
            )
            .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
        }

        writeln!(
            w,
            "      </gml:CompositeSurface></gml:exterior></gml:Solid></bldg:lod2Solid>"
        )
        .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
        for (f_idx, face) in solid.faces.iter().enumerate() {
            let poly_id = format!("{}poly{}", gml_id, f_idx);
            let surf_id = format!("{}surf{}", gml_id, f_idx);
            let tag = match face.kind {
                SurfaceKind::Roof => "bldg:RoofSurface",
                SurfaceKind::Wall => "bldg:WallSurface",
                SurfaceKind::Ground => "bldg:GroundSurface",
            };
            writeln!(
                w,
                "      <bldg:boundedBy><{} gml:id=\"{}\"><bldg:lod2MultiSurface><gml:MultiSurface><gml:surfaceMember xlink:href=\"#{}\"/></gml:MultiSurface></bldg:lod2MultiSurface></{}></bldg:boundedBy>",
                tag, surf_id, poly_id, tag
            )
            .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
        }
        writeln!(w, "    </bldg:Building>")
            .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
        writeln!(w, "  </core:cityObjectMember>")
            .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
    }

    // 2. 地形メッシュ（dem:ReliefFeature / TINRelief）出力
    if let Some(tris) = terrain_tris {
        writeln!(w, "  <core:cityObjectMember>")
            .map_err(|e| format!("CityGML地形書き込みエラー: {}", e))?;
        writeln!(w, r#"    <dem:ReliefFeature gml:id="terrain_relief">"#)
            .map_err(|e| format!("CityGML地形書き込みエラー: {}", e))?;
        writeln!(w, "      <gml:name>Terrain</gml:name>")
            .map_err(|e| format!("CityGML地形書き込みエラー: {}", e))?;
        writeln!(w, "      <dem:lod>1</dem:lod>")
            .map_err(|e| format!("CityGML地形書き込みエラー: {}", e))?;
        writeln!(
            w,
            r#"      <dem:reliefComponent><dem:TINRelief gml:id="terrain_tin"><dem:lod>1</dem:lod><dem:tin><gml:TriangulatedSurface><gml:trianglePatches>"#
        )
        .map_err(|e| format!("CityGML地形書き込みエラー: {}", e))?;

        for tri in tris {
            writeln!(
                w,
                "        <gml:Triangle><gml:exterior><gml:LinearRing><gml:posList srsDimension=\"3\">{:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4}</gml:posList></gml:LinearRing></gml:exterior></gml:Triangle>",
                tri[0][0], tri[0][1], tri[0][2],
                tri[1][0], tri[1][1], tri[1][2],
                tri[2][0], tri[2][1], tri[2][2],
                tri[0][0], tri[0][1], tri[0][2]
            )
            .map_err(|e| format!("CityGML地形書き込みエラー: {}", e))?;
        }

        writeln!(
            w,
            "      </gml:trianglePatches></gml:TriangulatedSurface></dem:tin></dem:TINRelief></dem:reliefComponent>"
        )
        .map_err(|e| format!("CityGML地形書き込みエラー: {}", e))?;
        writeln!(w, "    </dem:ReliefFeature>")
            .map_err(|e| format!("CityGML地形書き込みエラー: {}", e))?;
        writeln!(w, "  </core:cityObjectMember>")
            .map_err(|e| format!("CityGML地形書き込みエラー: {}", e))?;
    }

    writeln!(w, "</core:CityModel>")
        .map_err(|e| format!("CityGML書き込みエラー: {}", e))?;
    w.flush().map_err(|e| format!("フラッシュエラー: {}", e))?;
    Ok(())
}

// =======================================================================
// 3. IFC (IFC2X3 STEP) 出力（用途地域カラー & IfcPropertySet & 地形サーフェス対応）
// =======================================================================
fn write_ifc(
    solids: &[BuildingSolid],
    output_path: &Path,
    enable_land_use_color: bool,
    rules_map: &HashMap<String, &LandUseRule>,
    terrain_tris: Option<&[[[f64; 3]; 3]]>,
    terrain_color: &str,
) -> Result<(), String> {
    let (min_x, min_y) =  compute_min_xy_with_terrain(solids, terrain_tris);
    let file = File::create(output_path)
        .map_err(|e| format!("IFCファイル作成エラー ({:?}): {}", output_path, e))?;
    let mut w = BufWriter::new(file);

    writeln!(
        w,
        "ISO-10303-21;\n\
HEADER;\n\
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');\n\
FILE_NAME('city_model.ifc','2026-01-01T00:00:00',(''),(''),'3D City Model Tool','3D City Model Tool','');\n\
FILE_SCHEMA(('IFC2X3'));\n\
ENDSEC;\n\
DATA;\n\
#1=IFCPERSON($,$,'User',$,$,$,$,$);\n\
#2=IFCORGANIZATION($,'Organization',$,$,$);\n\
#3=IFCPERSONANDORGANIZATION(#1,#2,$);\n\
#4=IFCAPPLICATION(#2,'1.0','3D City Model Tool','3DCityModelTool');\n\
#5=IFCOWNERHISTORY(#3,#4,$,.ADDED.,$,#3,#4,0);\n\
#6=IFCDIRECTION((1.,0.,0.));\n\
#7=IFCDIRECTION((0.,1.,0.));\n\
#8=IFCDIRECTION((0.,0.,1.));\n\
#9=IFCCARTESIANPOINT((0.,0.,0.));\n\
#10=IFCAXIS2PLACEMENT3D(#9,#8,#6);\n\
#11=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#10,$);\n\
#12=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);\n\
#13=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);\n\
#14=IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);\n\
#15=IFCUNITASSIGNMENT((#12,#13,#14));\n\
#16=IFCPROJECT('0000000000000000000001',#5,'CityModel',$,$,$,$,(#11),#15);\n\
#17=IFCLOCALPLACEMENT($,#10);\n\
#18=IFCSITE('0000000000000000000002',#5,'Site',$,$,#17,$,$,.ELEMENT.,$,$,$,$,$);\n\
#19=IFCBUILDING('0000000000000000000003',#5,'BuildingGroup',$,$,#17,$,$,.ELEMENT.,$,$,$);\n\
#20=IFCRELAGGREGATES('0000000000000000000004',#5,$,$,#16,(#18));\n\
#21=IFCRELAGGREGATES('0000000000000000000005',#5,$,$,#18,(#19));"
    )
    .map_err(|e| format!("IFC書き込みエラー: {}", e))?;

    let mut eid: usize = 100;

    // 1. デフォルトカラー用の PresentationStyleAssignment を事前定義
    let style_futsu = write_ifc_surface_style(&mut w, &mut eid, "DefaultFutsu", [0.92, 0.90, 0.85])?;
    let style_kenrou = write_ifc_surface_style(&mut w, &mut eid, "DefaultKenrou", [0.78, 0.80, 0.84])?;
    let style_muhekisha =
        write_ifc_surface_style(&mut w, &mut eid, "DefaultMuhekisha", [0.72, 0.82, 0.88])?;

    // 2. 用途地域ごとの PresentationStyleAssignment マップを作成
    let mut lu_style_ids: HashMap<String, usize> = HashMap::new();
    if enable_land_use_color {
        let mut sorted_rules: Vec<(&String, &&LandUseRule)> = rules_map.iter().collect();
        sorted_rules.sort_by_key(|(name, _)| *name);

        for (lu_name, rule) in sorted_rules {
            let rgb = parse_hex_color(&rule.color);
            let style_assign_id = write_ifc_surface_style(&mut w, &mut eid, lu_name, rgb)?;
            lu_style_ids.insert(lu_name.clone(), style_assign_id);
        }
    }

    let mut proxy_ids = Vec::new();

    // 3. 各建物の Brep ジオメトリとスタイル紐付け（IFCSTYLEDITEM）を出力
    for (idx, solid) in solids.iter().enumerate() {
        let mut face_ids = Vec::new();
        for face in &solid.faces {
            let mut pt_ids = Vec::new();
            for v in &face.vertices {
                let pt_id = eid;
                eid += 1;
                writeln!(
                    w,
                    "#{}=IFCCARTESIANPOINT(({:.4},{:.4},{:.4}));",
                    pt_id,
                    v[0] - min_x,
                    v[1] - min_y,
                    v[2]
                )
                .map_err(|e| format!("IFC書き込みエラー: {}", e))?;
                pt_ids.push(pt_id);
            }
            let poly_id = eid;
            eid += 1;
            let pts_str = pt_ids
                .iter()
                .map(|id| format!("#{}", id))
                .collect::<Vec<_>>()
                .join(",");
            writeln!(w, "#{}=IFCPOLYLOOP(({}));", poly_id, pts_str)
                .map_err(|e| format!("IFC書き込みエラー: {}", e))?;

            let bound_id = eid;
            eid += 1;
            writeln!(w, "#{}=IFCFACEOUTERBOUND(#{},.T.);", bound_id, poly_id)
                .map_err(|e| format!("IFC書き込みエラー: {}", e))?;

            let face_id = eid;
            eid += 1;
            writeln!(w, "#{}=IFCFACE((#{}));", face_id, bound_id)
                .map_err(|e| format!("IFC書き込みエラー: {}", e))?;
            face_ids.push(face_id);
        }

        let shell_id = eid;
        eid += 1;
        let faces_str = face_ids
            .iter()
            .map(|id| format!("#{}", id))
            .collect::<Vec<_>>()
            .join(",");
        writeln!(w, "#{}=IFCCLOSEDSHELL(({}));", shell_id, faces_str)
            .map_err(|e| format!("IFC書き込みエラー: {}", e))?;

        let brep_id = eid;
        eid += 1;
        writeln!(w, "#{}=IFCFACETEDBREP(#{});", brep_id, shell_id)
            .map_err(|e| format!("IFC書き込みエラー: {}", e))?;

        // ★ Brep ソリッドに用途地域（または種別デフォルト）の表面スタイルを割り当て
        let target_style_id = if enable_land_use_color {
            solid
            .land_use
            .as_ref()
            .and_then(|lu| lu_style_ids.get(lu.trim()))
            .copied()
            .unwrap_or(style_futsu)
        } else if solid.category.contains("堅ろう") || solid.category.contains("堅牢") {
            style_kenrou
        } else if solid.category.contains("無壁舎") {
            style_muhekisha
        } else {
            style_futsu
        };

        let styled_item_id = eid;
        eid += 1;
        writeln!(
            w,
            "#{}=IFCSTYLEDITEM(#{},(#{}),$);",
            styled_item_id, brep_id, target_style_id
        )
        .map_err(|e| format!("IFC書き込みエラー: {}", e))?;

        let shape_rep_id = eid;
        eid += 1;
        writeln!(
            w,
            "#{}=IFCSHAPEREPRESENTATION(#11,'Body','Brep',(#{}));",
            shape_rep_id, brep_id
        )
        .map_err(|e| format!("IFC書き込みエラー: {}", e))?;

        let prod_shape_id = eid;
        eid += 1;
        writeln!(
            w,
            "#{}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{}));",
            prod_shape_id, shape_rep_id
        )
        .map_err(|e| format!("IFC書き込みエラー: {}", e))?;

        let proxy_id = eid;
        eid += 1;
        let guid = format!("{:022X}", idx + 1000);
        writeln!(
            w,
            "#{}=IFCBUILDINGELEMENTPROXY('{}',#5,'{}','{}',$,#17,#{},$,.ELEMENT.);",
            proxy_id,
            guid,
            encode_ifc_string(&solid.id),
            encode_ifc_string(&solid.category),
            prod_shape_id
        )
        .map_err(|e| format!("IFC書き込みエラー: {}", e))?;

        // 各建物要素（proxy_id）に IfcPropertySet を付与
        let attrs = BuildingAttributes {
            building_id: solid.id.clone(),
            category: solid.category.clone(),
            land_use: solid.land_use.clone(),
            elevation: solid.base_elevation,
            floors: solid.floors,
            height: solid.eave_height,
            roof_type: solid.roof_type_label.clone(),
        };
        write_building_pset(&mut w, &mut eid, 5, proxy_id, &attrs)?;

        proxy_ids.push(proxy_id);
    }

    // 4. 地形サーフェス（IFCSHELLBASEDSURFACEMODEL）を出力し、#18 (IfcSite) に配置
    if let Some(tris) = terrain_tris {
    let terrain_rgb = parse_hex_color(terrain_color);
    let style_terrain =
    write_ifc_surface_style(&mut w, &mut eid, "TerrainMaterial", terrain_rgb)?;
    let mut face_ids = Vec::with_capacity(tris.len());
    for tri in tris {
    let mut pt_ids = [0usize; 3];
    for (k, v) in tri.iter().enumerate() {
    let pt_id = eid;
    eid += 1;
    writeln!(
    w,
    "#{}=IFCCARTESIANPOINT(({:.4},{:.4},{:.4}));",
    pt_id,
    v[0] - min_x,
    v[1] - min_y,
    v[2]
    )
    .map_err(|e| format!("IFC地形書き込みエラー: {}", e))?;
    pt_ids[k] = pt_id;
    }
    let poly_id = eid;
    eid += 1;
    writeln!(
    w,
    "#{}=IFCPOLYLOOP((#{},#{},#{}));",
    poly_id, pt_ids[0], pt_ids[1], pt_ids[2]
    )
    .map_err(|e| format!("IFC地形書き込みエラー: {}", e))?;
    let bound_id = eid;
    eid += 1;
    writeln!(w, "#{}=IFCFACEOUTERBOUND(#{},.T.);", bound_id, poly_id)
    .map_err(|e| format!("IFC地形書き込みエラー: {}", e))?;
    let face_id = eid;
    eid += 1;
    writeln!(w, "#{}=IFCFACE((#{}));", face_id, bound_id)
    .map_err(|e| format!("IFC地形書き込みエラー: {}", e))?;
    face_ids.push(face_id);
    }
    let open_shell_id = eid;
    eid += 1;
    let faces_str = face_ids
    .iter()
    .map(|id| format!("#{}", id))
    .collect::<Vec<_>>()
    .join(",");
    writeln!(w, "#{}=IFCOPENSHELL(({}));", open_shell_id, faces_str)
    .map_err(|e| format!("IFC地形書き込みエラー: {}", e))?;
    let sbsm_id = eid;
    eid += 1;
    writeln!(
    w,
    "#{}=IFCSHELLBASEDSURFACEMODEL((#{}));",
    sbsm_id, open_shell_id
    )
    .map_err(|e| format!("IFC地形書き込みエラー: {}", e))?;
    let styled_terrain_id = eid;
    eid += 1;
    writeln!(
    w,
    "#{}=IFCSTYLEDITEM(#{},(#{}),$);",
    styled_terrain_id, sbsm_id, style_terrain
    )
    .map_err(|e| format!("IFC地形書き込みエラー: {}", e))?;
    let shape_rep_id = eid;
    eid += 1;
    writeln!(
    w,
    "#{}=IFCSHAPEREPRESENTATION(#11,'Body','SurfaceModel',(#{}));",
    shape_rep_id, sbsm_id
    )
    .map_err(|e| format!("IFC地形書き込みエラー: {}", e))?;
    let prod_shape_id = eid;
    eid += 1;
    writeln!(
    w,
    "#{}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{}));",
    prod_shape_id, shape_rep_id
    )
    .map_err(|e| format!("IFC地形書き込みエラー: {}", e))?;
    let terrain_proxy_id = eid;
    eid += 1;
    let terrain_guid = generate_ifc_guid(terrain_proxy_id);
    writeln!(
    w,
    "#{}=IFCBUILDINGELEMENTPROXY('{}',#5,'Terrain','{}',$,#17,#{},$,.ELEMENT.);",
    terrain_proxy_id,
    terrain_guid,
    encode_ifc_string("地形メッシュ"),
    prod_shape_id
    )
    .map_err(|e| format!("IFC地形書き込みエラー: {}", e))?;
    // 地形要素は敷地 (#18 IfcSite) に所属させる
    let rel_site_id = eid;
    eid += 1;
    let rel_site_guid = generate_ifc_guid(rel_site_id);
    writeln!(
    w,
    "#{}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{}',#5,$,$,(#{}),#18);",
    rel_site_id, rel_site_guid, terrain_proxy_id
    )
    .map_err(|e| format!("IFC地形書き込みエラー: {}", e))?;
    }

let proxies_str = proxy_ids
        .iter()
        .map(|id| format!("#{}", id))
        .collect::<Vec<_>>()
        .join(",");
    writeln!(
        w,
        "#{}=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000006',#5,$,$,({}),#19);\n\
ENDSEC;\n\
END-ISO-10303-21;",
        eid, proxies_str
    )
    .map_err(|e| format!("IFC書き込みエラー: {}", e))?;

    w.flush().map_err(|e| format!("フラッシュエラー: {}", e))?;
    Ok(())
}

/// 建物の要素（proxy_id）に対してIfcPropertySetとIfcRelDefinesByPropertiesを書き込む
fn write_building_pset<W: Write>(
    w: &mut W,
    next_id: &mut usize,
    owner_history_id: usize,
    target_element_id: usize,
    attrs: &BuildingAttributes,
) -> Result<(), String> {
    let mut prop_ids = Vec::new();

    // 1. 建物ID (IfcLabel)
    let id_bid = *next_id;
    *next_id += 1;
    writeln!(
        w,
        "#{}=IFCPROPERTYSINGLEVALUE('{}',$,IFCLABEL('{}'),$);",
        id_bid,
        encode_ifc_string("建物ID"),
        encode_ifc_string(&attrs.building_id)
    )
    .map_err(|e| format!("IFC属性書き込みエラー: {}", e))?;
    prop_ids.push(format!("#{}", id_bid));

    // 2. 種別 (IfcLabel)
    let id_cat = *next_id;
    *next_id += 1;
    writeln!(
        w,
        "#{}=IFCPROPERTYSINGLEVALUE('{}',$,IFCLABEL('{}'),$);",
        id_cat,
        encode_ifc_string("種別"),
        encode_ifc_string(&attrs.category)
    )
    .map_err(|e| format!("IFC属性書き込みエラー: {}", e))?;
    prop_ids.push(format!("#{}", id_cat));

    // 3. 用途地域 (IfcLabel)
    let land_use_str = attrs.land_use.as_deref().unwrap_or("未指定");
    let id_lu = *next_id;
    *next_id += 1;
    writeln!(
        w,
        "#{}=IFCPROPERTYSINGLEVALUE('{}',$,IFCLABEL('{}'),$);",
        id_lu,
        encode_ifc_string("用途地域"),
        encode_ifc_string(land_use_str)
    )
    .map_err(|e| format!("IFC属性書き込みエラー: {}", e))?;
    prop_ids.push(format!("#{}", id_lu));

    // 4. 標高 (IfcReal)
    let id_elev = *next_id;
    *next_id += 1;
    writeln!(
        w,
        "#{}=IFCPROPERTYSINGLEVALUE('{}',$,IFCREAL({:.3}),$);",
        id_elev,
        encode_ifc_string("標高"),
        attrs.elevation
    )
    .map_err(|e| format!("IFC属性書き込みエラー: {}", e))?;
    prop_ids.push(format!("#{}", id_elev));

    // 5. 階数 (IfcInteger)
    let id_floors = *next_id;
    *next_id += 1;
    writeln!(
        w,
        "#{}=IFCPROPERTYSINGLEVALUE('{}',$,IFCINTEGER({}),$);",
        id_floors,
        encode_ifc_string("階数"),
        attrs.floors
    )
    .map_err(|e| format!("IFC属性書き込みエラー: {}", e))?;
    prop_ids.push(format!("#{}", id_floors));

    // 6. 建物高さ (IfcReal)
    let id_height = *next_id;
    *next_id += 1;
    writeln!(
        w,
        "#{}=IFCPROPERTYSINGLEVALUE('{}',$,IFCREAL({:.2}),$);",
        id_height,
        encode_ifc_string("建物高さ"),
        attrs.height
    )
    .map_err(|e| format!("IFC属性書き込みエラー: {}", e))?;
    prop_ids.push(format!("#{}", id_height));

    // 7. 屋根形状 (IfcLabel)
    let id_roof = *next_id;
    *next_id += 1;
    writeln!(
        w,
        "#{}=IFCPROPERTYSINGLEVALUE('{}',$,IFCLABEL('{}'),$);",
        id_roof,
        encode_ifc_string("屋根形状"),
        encode_ifc_string(&attrs.roof_type)
    )
    .map_err(|e| format!("IFC属性書き込みエラー: {}", e))?;
    prop_ids.push(format!("#{}", id_roof));

    // 8. IfcPropertySet の生成
    let pset_id = *next_id;
    *next_id += 1;
    let pset_guid = generate_ifc_guid(pset_id);
    writeln!(
        w,
        "#{}=IFCPROPERTYSET('{}',#{},'{}',$,({}));",
        pset_id,
        pset_guid,
        owner_history_id,
        encode_ifc_string("建物属性"),
        prop_ids.join(",")
    )
    .map_err(|e| format!("IFC属性書き込みエラー: {}", e))?;

    // 9. IfcRelDefinesByProperties で建物要素に紐付け
    let rel_id = *next_id;
    *next_id += 1;
    let rel_guid = generate_ifc_guid(rel_id);
    writeln!(
        w,
        "#{}=IFCRELDEFINESBYPROPERTIES('{}',#{},$,$,(#{}),#{});",
        rel_id, rel_guid, owner_history_id, target_element_id, pset_id
    )
    .map_err(|e| format!("IFC属性書き込みエラー: {}", e))?;

    Ok(())
}

/// 22文字のユニークなIFC GUIDを生成（外部クレート不要の決定論的Base64風エンコード）
fn generate_ifc_guid(seed: usize) -> String {
    const CHARS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$";
    let mut val = (seed as u128)
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let mut out = String::with_capacity(22);
    // 先頭文字はIFC仕様上 '0'〜'3' の範囲に収める
    out.push(CHARS[(val & 0x3) as usize] as char);
    val >>= 2;
    for _ in 1..22 {
        out.push(CHARS[(val & 0x3F) as usize] as char);
        val = val.rotate_left(6) ^ (seed as u128);
    }
    out
}

/// IFC2X3 の表面スタイル定義（IfcColourRgb → IfcSurfaceStyleShading → IfcSurfaceStyle → IfcPresentationStyleAssignment）を書き出し、Assignment のエンティティIDを返す
fn write_ifc_surface_style<W: Write>(
    w: &mut W,
    eid: &mut usize,
    name: &str,
    rgb: [f64; 3],
) -> Result<usize, String> {
    let color_id = *eid;
    *eid += 1;
    writeln!(
        w,
        "#{}=IFCCOLOURRGB('{}',{:.4},{:.4},{:.4});",
        color_id,
        encode_ifc_string(name),
        rgb[0],
        rgb[1],
        rgb[2]
    )
    .map_err(|e| format!("IFCスタイル書き込みエラー: {}", e))?;

    let shading_id = *eid;
    *eid += 1;
    writeln!(w, "#{}=IFCSURFACESTYLESHADING(#{});", shading_id, color_id)
        .map_err(|e| format!("IFCスタイル書き込みエラー: {}", e))?;

    let surface_style_id = *eid;
    *eid += 1;
    writeln!(
        w,
        "#{}=IFCSURFACESTYLE('{}',.BOTH.,(#{}));",
        surface_style_id,
        encode_ifc_string(name),
        shading_id
    )
    .map_err(|e| format!("IFCスタイル書き込みエラー: {}", e))?;

    let assign_id = *eid;
    *eid += 1;
    writeln!(
        w,
        "#{}=IFCPRESENTATIONSTYLEASSIGNMENT((#{}));",
        assign_id, surface_style_id
    )
    .map_err(|e| format!("IFCスタイル書き込みエラー: {}", e))?;

    Ok(assign_id)
}


// =======================================================================
// 共通ヘルパー関数
// =======================================================================
fn determine_height(props: &Option<JsonObject>, category: &str) -> f64 {
    if let Some(roof_h) =
    extract_number(props, &["屋上高さ", "roof_height"]).filter(|&h| h > 0.0)
    {
        return roof_h;
    }
    if let Some(floors) =
    extract_number(props, &["階層", "階数", "floors", "story"]).filter(|&f| f > 0.0)
    {
        return floors * 3.3;
    }
    let default_floors = if category.contains("堅ろう") || category.contains("堅牢") {
        3.0
    } else if category.contains("無壁舎") {
        1.0
    } else {
        2.0
    };
    default_floors * 3.3
}

fn determine_floors(props: &Option<JsonObject>, category: &str) -> i32 {
    extract_number(props, &["階層", "階数", "floors", "story"])
        .filter(|&f| f > 0.0)
        .map(|f| f.round() as i32)
        .unwrap_or_else(|| {
            if category.contains("堅ろう") || category.contains("堅牢") {
                3
            } else if category.contains("無壁舎") {
                1
            } else {
                2
            }
        })
}

fn extract_number(props: &Option<JsonObject>, keys: &[&str]) -> Option<f64> {
    let map = props.as_ref()?;
    for key in keys {
        if let Some(val) = map.get(*key) {
            match val {
                JsonValue::Number(n) => {
                    if let Some(num) = n.as_f64() {
                        if num.is_finite() {
                            return Some(num);
                        }
                    }
                }
                JsonValue::String(s) => {
                    if let Ok(num) = s.trim().parse::<f64>() {
                        if num.is_finite() {
                            return Some(num);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    None
}

fn extract_string(props: &Option<JsonObject>, keys: &[&str]) -> Option<String> {
    let map = props.as_ref()?;
    for key in keys {
        if let Some(JsonValue::String(s)) = map.get(*key) {
            if !s.trim().is_empty() {
                return Some(s.clone());
            }
        }
    }
    None
}

fn extract_polygon_rings(geom: &Geometry) -> Vec<Vec<Vec<[f64; 2]>>> {
    let mut out = Vec::new();
    match &geom.value {
        Value::Polygon(rings) => out.push(clean_rings(rings)),
        Value::MultiPolygon(polys) => {
            for rings in polys {
                out.push(clean_rings(rings));
            }
        }
        _ => {}
    }
    out
}

fn clean_rings(rings: &[Vec<Vec<f64>>]) -> Vec<Vec<[f64; 2]>> {
    rings
    .iter()
    .map(|ring| {
        let mut pts: Vec<[f64; 2]> = ring.iter().map(|c| [c[0], c[1]]).collect();
        if pts.len() > 1 {
            let f = pts.first().unwrap();
            let l = pts.last().unwrap();
            if (f[0] - l[0]).abs() < 1e-12 && (f[1] - l[1]).abs() < 1e-12 {
                pts.pop();
            }
        }
        pts
    })
    .collect()
}

fn polygon_signed_area(pts: &[[f64; 2]]) -> f64 {
    let mut area = 0.0;
    for i in 0..pts.len() {
        let j = (i + 1) % pts.len();
        area += pts[i][0] * pts[j][1] - pts[j][0] * pts[i][1];
    }
    area * 0.5
}

fn dist2d(a: [f64; 2], b: [f64; 2]) -> f64 {
    ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt()
}

fn midpoint(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
}

/// 建物群と地形三角形の全体から最小X・最小Y（ローカル原点オフセット）を算出
fn compute_min_xy_with_terrain(
    solids: &[BuildingSolid],
    terrain_tris: Option<&[[[f64; 3]; 3]]>,
) -> (f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    for s in solids {
        for f in &s.faces {
            for v in &f.vertices {
                if v[0] < min_x {
                    min_x = v[0];
                }
                if v[1] < min_y {
                    min_y = v[1];
                }
            }
        }
    }
    if let Some(tris) = terrain_tris {
        for tri in tris {
            for v in tri {
                if v[0] < min_x {
                    min_x = v[0];
                }
                if v[1] < min_y {
                    min_y = v[1];
                }
            }
        }
    }
    if !min_x.is_finite() {
        min_x = 0.0;
    }
    if !min_y.is_finite() {
        min_y = 0.0;
    }
    (min_x, min_y)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
    }

fn sanitize_gml_id(s: &str) -> String {
s.chars()
.map(|c| {
if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
c
} else {
'_'
}
})
.collect()
}

fn lerp2d(a: [f64; 2], b: [f64; 2], t: f64) -> [f64; 2] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}