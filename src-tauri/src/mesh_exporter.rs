use geojson::{Feature, GeoJson, JsonObject, JsonValue, Value};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

/// 押し出し済みの3D三角形面
struct Triangle3D {
    vertices: [[f64; 3]; 3],
    category: String,
}

/// all_triangles.geojson と地形メッシュ（任意）から OBJ または DXF を書き出す
pub fn export_triangles_to_3d(
    tri_geojson_path: &Path,
    app_data_dir: &Path,
    save_path: &str,
    format: &str,
    include_terrain: bool,
) -> Result<String, String> {
    let content = fs::read_to_string(tri_geojson_path)
        .map_err(|e| format!("三角メッシュファイルの読み込みエラー: {}", e))?;
    let geojson: GeoJson = content
        .parse()
        .map_err(|e| format!("GeoJSONパースエラー: {}", e))?;

    // 自動接地用に地形グリッドを読み込む（未生成なら None）
    let terrain_grid = crate::terrain_builder::load_terrain_grid(app_data_dir)?;

    let mut building_tris: Vec<Triangle3D> = Vec::new();
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;

    // 1. 建物の三角メッシュを読み込み、3Dソリッド（上面・底面・側面）を構築
    if let GeoJson::FeatureCollection(fc) = geojson {
        for feature in &fc.features {
            if let Some(extruded) = extrude_triangle_feature(feature, terrain_grid.as_ref()) {
                for tri in &extruded {
                    for v in &tri.vertices {
                        if v[0] < min_x {
                            min_x = v[0];
                        }
                        if v[1] < min_y {
                            min_y = v[1];
                        }
                    }
                }
                building_tris.extend(extruded);
            }
        }
    }

    if building_tris.is_empty() {
        return Err("出力対象の建物三角形データが見つかりませんでした。".to_string());
    }

    // 2. 地形メッシュ（terrain_grid.json）の読み込み（有効時のみ）
    let terrain_tris = if include_terrain {
        crate::terrain_builder::load_terrain_triangles(app_data_dir)?
    } else {
        None
    };

    // 地形を含めた全体のローカル原点オフセット（min_x, min_y）を更新
    if let Some(t_tris) = &terrain_tris {
        for tri in t_tris {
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

    let out_path = Path::new(save_path);
    match format {
        "obj" => write_obj(&building_tris, terrain_tris.as_deref(), min_x, min_y, out_path)?,
        "dxf" => write_dxf(&building_tris, terrain_tris.as_deref(), min_x, min_y, out_path)?,
        _ => return Err(format!("未対応のファイル形式です: {}", format)),
    }

    let terrain_msg = match &terrain_tris {
        Some(tris) => format!(" / 地形: {} 三角形", tris.len()),
        None => String::new(),
    };

    Ok(format!(
        "{} 形式で3Dモデルを出力しました（建物: {} 面{}）",
        format.to_uppercase(),
        building_tris.len(),
        terrain_msg
    ))
}

/// 2D三角形フィーチャを標高〜（標高+建物高さ）で押し出して閉じた3D三角形群にする
fn extrude_triangle_feature(
    feature: &Feature,
    terrain_grid: Option<&crate::terrain_builder::TerrainGridData>,
) -> Option<Vec<Triangle3D>> {
    let geom = feature.geometry.as_ref()?;
    let rings = match &geom.value {
        Value::Polygon(r) => r,
        _ => return None,
    };
    let ext = rings.first()?;
    if ext.len() < 3 {
        return None;
    }

    let mut pts = [
        [ext[0][0], ext[0][1]],
        [ext[1][0], ext[1][1]],
        [ext[2][0], ext[2][1]],
    ];
    // 反時計回り（CCW）に揃える
    let cross = (pts[1][0] - pts[0][0]) * (pts[2][1] - pts[0][1])
        - (pts[1][1] - pts[0][1]) * (pts[2][0] - pts[0][0]);
    if cross.abs() < 1e-12 {
        return None;
    }
    if cross < 0.0 {
        pts.swap(1, 2);
    }

    // 標高属性があれば優先し、無ければ地形グリッドから自動接地
    let z0 = extract_number(&feature.properties, &["標高", "elevation"])
        .or_else(|| terrain_grid.and_then(|g| g.sample_footprint_ground_z(&pts)))
        .unwrap_or(0.0);

    let category = extract_string(&feature.properties, &["種別", "building_category"])
        .unwrap_or_else(|| "普通建物".to_string());
    let height = determine_height(&feature.properties, &category);
    let z1 = z0 + height;

    let b0 = [pts[0][0], pts[0][1], z0];
    let b1 = [pts[1][0], pts[1][1], z0];
    let b2 = [pts[2][0], pts[2][1], z0];

    let t0 = [pts[0][0], pts[0][1], z1];
    let t1 = [pts[1][0], pts[1][1], z1];
    let t2 = [pts[2][0], pts[2][1], z1];

    let mut tris = Vec::with_capacity(8);

    // 上面 (+Z)
    tris.push(Triangle3D {
        vertices: [t0, t1, t2],
        category: category.clone(),
    });
    // 底面 (-Z)
    tris.push(Triangle3D {
        vertices: [b0, b2, b1],
        category: category.clone(),
    });

    // 側面3辺（各辺2三角形）
    for (ba, bb, ta, tb) in [(b0, b1, t0, t1), (b1, b2, t1, t2), (b2, b0, t2, t0)] {
        tris.push(Triangle3D {
            vertices: [ba, bb, tb],
            category: category.clone(),
        });
        tris.push(Triangle3D {
            vertices: [ba, tb, ta],
            category: category.clone(),
        });
    }

    Some(tris)
}


// =======================================================================
// 1. Wavefront OBJ (.obj) 出力（建物グループ + Terrain グループ）
// =======================================================================
fn write_obj(
    building_tris: &[Triangle3D],
    terrain_tris: Option<&[[[f64; 3]; 3]]>,
    min_x: f64,
    min_y: f64,
    output_path: &Path,
) -> Result<(), String> {
    let file = File::create(output_path)
        .map_err(|e| format!("OBJファイル作成エラー ({:?}): {}", output_path, e))?;
    let mut w = BufWriter::new(file);

    writeln!(w, "# 3D City Model Tool - Wavefront OBJ")
        .map_err(|e| format!("OBJ書き込みエラー: {}", e))?;
    writeln!(
        w,
        "# Local Origin Offset: X={:.4}, Y={:.4}, Z=0.0000",
        min_x, min_y
    )
    .map_err(|e| format!("OBJ書き込みエラー: {}", e))?;

    let mut v_idx: usize = 1;

    // 1. 建物メッシュ出力
    writeln!(w, "\ng Buildings\no Buildings")
        .map_err(|e| format!("OBJ書き込みエラー: {}", e))?;

    for tri in building_tris {
        for v in &tri.vertices {
            writeln!(
                w,
                "v {:.4} {:.4} {:.4}",
                v[0] - min_x,
                v[1] - min_y,
                v[2]
            )
            .map_err(|e| format!("OBJ書き込みエラー: {}", e))?;
        }
        writeln!(w, "f {} {} {}", v_idx, v_idx + 1, v_idx + 2)
            .map_err(|e| format!("OBJ書き込みエラー: {}", e))?;
        v_idx += 3;
    }

    // 2. 地形メッシュ出力（別グループ g Terrain / o Terrain として分離）
    if let Some(t_tris) = terrain_tris {
        writeln!(w, "\ng Terrain\no Terrain")
            .map_err(|e| format!("OBJ地形書き込みエラー: {}", e))?;

        for tri in t_tris {
            for v in tri {
                writeln!(
                    w,
                    "v {:.4} {:.4} {:.4}",
                    v[0] - min_x,
                    v[1] - min_y,
                    v[2]
                )
                .map_err(|e| format!("OBJ地形書き込みエラー: {}", e))?;
            }
            writeln!(w, "f {} {} {}", v_idx, v_idx + 1, v_idx + 2)
                .map_err(|e| format!("OBJ地形書き込みエラー: {}", e))?;
            v_idx += 3;
        }
    }

    w.flush().map_err(|e| format!("フラッシュエラー: {}", e))?;
    Ok(())
}

// =======================================================================
// 2. AutoCAD DXF (.dxf) 出力（建物レイヤ + TERRAIN レイヤ）
// =======================================================================
fn write_dxf(
    building_tris: &[Triangle3D],
    terrain_tris: Option<&[[[f64; 3]; 3]]>,
    min_x: f64,
    min_y: f64,
    output_path: &Path,
) -> Result<(), String> {
    let file = File::create(output_path)
        .map_err(|e| format!("DXFファイル作成エラー ({:?}): {}", output_path, e))?;
    let mut w = BufWriter::new(file);

    writeln!(
        w,
        "0\nSECTION\n2\nHEADER\n9\n$INSUNITS\n70\n6\n0\nENDSEC\n0\nSECTION\n2\nENTITIES"
    )
    .map_err(|e| format!("DXF書き込みエラー: {}", e))?;

    // 1. 建物 3DFACE 出力（種別ごとにレイヤ分け）
    for tri in building_tris {
        let (layer, color_idx) = if tri.category.contains("堅ろう") || tri.category.contains("堅牢")
        {
            ("KENROU_BUILDING", 5) // 青系
        } else if tri.category.contains("無壁舎") {
            ("MUHEKISHA_BUILDING", 4) // シアン系
        } else {
            ("FUTSU_BUILDING", 7) // 白/黒
        };

        write_dxf_3dface(&mut w, layer, color_idx, &tri.vertices, min_x, min_y)?;
    }

    // 2. 地形 3DFACE 出力（TERRAIN レイヤ / 緑系 ACI=3）
    if let Some(t_tris) = terrain_tris {
        for tri in t_tris {
            write_dxf_3dface(&mut w, "TERRAIN", 3, tri, min_x, min_y)?;
        }
    }

    writeln!(w, "0\nENDSEC\n0\nEOF")
        .map_err(|e| format!("DXF書き込みエラー: {}", e))?;

    w.flush().map_err(|e| format!("フラッシュエラー: {}", e))?;
    Ok(())
}

fn write_dxf_3dface<W: Write>(
    w: &mut W,
    layer: &str,
    color_idx: i32,
    verts: &[[f64; 3]; 3],
    min_x: f64,
    min_y: f64,
) -> Result<(), String> {
    let p0 = [verts[0][0] - min_x, verts[0][1] - min_y, verts[0][2]];
    let p1 = [verts[1][0] - min_x, verts[1][1] - min_y, verts[1][2]];
    let p2 = [verts[2][0] - min_x, verts[2][1] - min_y, verts[2][2]];

    // DXFの3DFACEは4頂点指定のため、三角形の場合は4点目に3点目と同じ座標を指定
    writeln!(
        w,
        "0\n3DFACE\n8\n{}\n62\n{}\n\
10\n{:.4}\n20\n{:.4}\n30\n{:.4}\n\
11\n{:.4}\n21\n{:.4}\n31\n{:.4}\n\
12\n{:.4}\n22\n{:.4}\n32\n{:.4}\n\
13\n{:.4}\n23\n{:.4}\n33\n{:.4}",
        layer,
        color_idx,
        p0[0], p0[1], p0[2],
        p1[0], p1[1], p1[2],
        p2[0], p2[1], p2[2],
        p2[0], p2[1], p2[2]
    )
    .map_err(|e| format!("DXF 3DFACE書き込みエラー: {}", e))
}

// =======================================================================
// 共通ヘルパー関数
// =======================================================================
fn determine_height(props: &Option<JsonObject>, category: &str) -> f64 {
    if let Some(roof_h) = extract_number(props, &["屋上高さ", "roof_height"]).filter(|&h| h > 0.0)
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