use geojson::{Feature, FeatureCollection, GeoJson, Geometry, JsonObject, JsonValue, Value};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

// フロントエンドの Triangle 型（vertices: [[number, number], [number, number], [number, number]]）と互換性を持たせた構造体
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Triangle {
    pub vertices: [[f64; 2]; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<JsonObject>,
}

// 外周リングと内周リング（穴）のペアを保持する内部用構造体
struct PolygonWithHoles {
    exterior: Vec<Point>,
    holes: Vec<Vec<Point>>,
    properties: Option<JsonObject>,
}

// AppData/data 内の 3種類の建物ファイル（普通・堅ろう・無壁舎）をすべて読み込み、三角メッシュに分割して保存する
pub fn process_all_buildings_to_triangles(app_data_dir: &Path) -> Result<Vec<Triangle>, String> {
    // 地形グリッドが生成済みであれば読み込む（標高未設定建物の自動接地に使用）
    let terrain_grid = crate::terrain_builder::load_terrain_grid(app_data_dir)?;

    let targets = [
        ("_futsu.geojson", "普通建物"),
        ("_kenrou.geojson", "堅ろう建物"),
        ("_muhekisha.geojson", "無壁舎"),
    ];

    let mut all_triangles = Vec::new();
    let mut merged_foreign_members: Option<JsonObject> = None;

    for (suffix, building_type) in targets {
        // 該当する最新ファイルを探す（対象建物が0件でファイルがない場合はスキップ）
        if let Some(target_file) = find_latest_file_with_suffix(app_data_dir, suffix)? {
            let (tris, foreign_members) =
                split_polygon_file_to_triangles(&target_file, building_type, terrain_grid.as_ref())?;
            all_triangles.extend(tris);

            if merged_foreign_members.is_none() {
                merged_foreign_members = foreign_members;
            }
        }
    }

    if all_triangles.is_empty() {
        return Err(
            "分割対象の建物GeoJSONファイル（*_futsu / *_kenrou / *_muhekisha）が見つからないか、有効なポリゴンがありません。"
                .into(),
        );
    }

    // 後のOBJ / DXF出力用に、属性情報を保持したまま GeoJSON として保存
    let output_path = app_data_dir.join("all_triangles.geojson");
    save_triangles_as_geojson(&all_triangles, merged_foreign_members, &output_path)?;

    Ok(all_triangles)
}

// 指定したサフィックスを持つ最新のファイルを検索する
fn find_latest_file_with_suffix(dir: &Path, suffix: &str) -> Result<Option<PathBuf>, String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("フォルダを開けません ({:?}): {}", dir, e))?;

    let latest = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|name| name.ends_with(suffix))
                    .unwrap_or(false)
        })
        .max_by_key(|path| {
            path.metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        });

    Ok(latest)
}

/// 建物の外周ポリゴン（exterior）から地形グリッド上の最低地盤高を算出し、properties["標高"] に補完する
fn apply_ground_elevation_to_props(
    exterior: &[Point],
    props: &mut JsonObject,
    terrain_grid: Option<&crate::terrain_builder::TerrainGridData>,
) {
    let Some(grid) = terrain_grid else {
        return;
    };

    // すでに有効な「標高」または「elevation」が入っている場合は上書きしない
    let has_valid_elev = ["標高", "elevation"]
        .iter()
        .find_map(|k| {
            props.get(*k).and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
            })
        })
        .map(|z| z.is_finite())
        .unwrap_or(false);

    if has_valid_elev {
        return;
    }

    let footprint_pts: Vec<[f64; 2]> = exterior.iter().map(|p| [p.x, p.y]).collect();
    if let Some(ground_z) = grid.sample_footprint_ground_z(&footprint_pts) {
        props.insert("標高".to_string(), JsonValue::from(ground_z));
    }
}

// 単一のGeoJSONファイルを読み込み、三角形リストに変換する
pub fn split_polygon_file_to_triangles(
    file_path: &Path,
    building_type: &str,
    terrain_grid: Option<&crate::terrain_builder::TerrainGridData>,
) -> Result<(Vec<Triangle>, Option<JsonObject>), String> {
    let content = fs::read_to_string(file_path)
        .map_err(|e| format!("ファイル読み込みエラー ({:?}): {}", file_path, e))?;

    let geojson_data: GeoJson = content
        .parse()
        .map_err(|e| format!("GeoJSONパースエラー ({:?}): {}", file_path, e))?;

    let foreign_members = match &geojson_data {
        GeoJson::FeatureCollection(c) => c.foreign_members.clone(),
        _ => None,
    };

    let polygons = extract_polygons_with_holes(&geojson_data)?;
    let mut triangles = Vec::new();

    for poly in polygons {
        // 元の属性に建物種別を補完
        let mut props = poly.properties.unwrap_or_else(JsonObject::new);
        props
            .entry("building_category".to_string())
            .or_insert_with(|| JsonValue::from(building_type));

        // 三角形分割前に、元ポリゴン全体の最低地盤高を算出して全三角形に共通の「標高」を付与
        apply_ground_elevation_to_props(&poly.exterior, &mut props, terrain_grid);

        let tris = compute_triangle_mesh(&poly.exterior, &poly.holes, Some(props))?;
        triangles.extend(tris);
    }

    Ok((triangles, foreign_members))
}

// 外周リングと内周リング（穴）を earcutr で三角形メッシュに分割する
fn compute_triangle_mesh(
    exterior: &[Point],
    holes: &[Vec<Point>],
    original_props: Option<JsonObject>,
) -> Result<Vec<Triangle>, String> {
    let clean_ext = remove_closing_point(exterior);
    if clean_ext.len() < 3 {
        return Err("外周の有効な頂点数が3未満です".into());
    }

    let mut all_points: Vec<Point> = Vec::new();
    let mut flat_coords: Vec<f64> = Vec::new();
    let mut hole_indices: Vec<usize> = Vec::new();

    // 1. 外周リングを追加
    for p in &clean_ext {
        all_points.push(*p);
        flat_coords.push(p.x);
        flat_coords.push(p.y);
    }

    // 2. 内周リング（中庭などの穴）があれば追加し、開始頂点インデックスを記録
    for hole in holes {
        let clean_hole = remove_closing_point(hole);
        if clean_hole.len() >= 3 {
            hole_indices.push(all_points.len());
            for p in &clean_hole {
                all_points.push(*p);
                flat_coords.push(p.x);
                flat_coords.push(p.y);
            }
        }
    }

    // 3. 耳切り法で三角形インデックスを取得
    let tri_indices = earcutr::earcut(&flat_coords, &hole_indices, 2)
        .map_err(|e| format!("三角メッシュ分割エラー: {:?}", e))?;

    let mut triangles = Vec::with_capacity(tri_indices.len() / 3);

    for chunk in tri_indices.chunks_exact(3) {
        let a = all_points[chunk[0]];
        let b = all_points[chunk[1]];
        let c = all_points[chunk[2]];

        triangles.push(Triangle {
            vertices: [[a.x, a.y], [b.x, b.y], [c.x, c.y]],
            properties: original_props.clone(),
        });
    }

    Ok(triangles)
}

// GeoJSONの末尾重複点（始点と同じ終点）を除去する
fn remove_closing_point(ring: &[Point]) -> Vec<Point> {
    let mut cleaned = ring.to_vec();
    if cleaned.len() > 1 {
        let first = cleaned.first().unwrap();
        let last = cleaned.last().unwrap();
        if (first.x - last.x).abs() < 1e-12 && (first.y - last.y).abs() < 1e-12 {
            cleaned.pop();
        }
    }
    cleaned
}

// --- GeoJSON抽出処理（外周＋穴対応） ---
fn extract_polygons_with_holes(geojson: &GeoJson) -> Result<Vec<PolygonWithHoles>, String> {
    let mut result = Vec::new();
    match geojson {
        GeoJson::FeatureCollection(c) => {
            for f in &c.features {
                if let Some(geom) = &f.geometry {
                    collect_from_geometry(geom, &f.properties, &mut result);
                }
            }
        }
        GeoJson::Feature(f) => {
            if let Some(geom) = &f.geometry {
                collect_from_geometry(geom, &f.properties, &mut result);
            }
        }
        GeoJson::Geometry(geom) => collect_from_geometry(geom, &None, &mut result),
    }
    Ok(result)
}

fn collect_from_geometry(
    geom: &Geometry,
    props: &Option<JsonObject>,
    result: &mut Vec<PolygonWithHoles>,
) {
    match &geom.value {
        Value::Polygon(rings) => {
            if let Some(poly) = parse_rings(rings, props) {
                result.push(poly);
            }
        }
        Value::MultiPolygon(polys) => {
            for rings in polys {
                if let Some(poly) = parse_rings(rings, props) {
                    result.push(poly);
                }
            }
        }
        _ => {}
    }
}

fn parse_rings(rings: &[Vec<Vec<f64>>], props: &Option<JsonObject>) -> Option<PolygonWithHoles> {
    let exterior_raw = rings.first()?;
    let exterior: Vec<Point> = exterior_raw
        .iter()
        .map(|c| Point { x: c[0], y: c[1] })
        .collect();

    let holes: Vec<Vec<Point>> = rings
        .iter()
        .skip(1)
        .map(|ring| ring.iter().map(|c| Point { x: c[0], y: c[1] }).collect())
        .collect();

    Some(PolygonWithHoles {
        exterior,
        holes,
        properties: props.clone(),
    })
}

// 分割後の三角形リストをGeoJSONファイルとして保存する
pub fn save_triangles_as_geojson(
    triangles: &[Triangle],
    foreign_members: Option<JsonObject>,
    output_path: &Path,
) -> Result<(), String> {
    let mut features = Vec::with_capacity(triangles.len());

    for (index, tri) in triangles.iter().enumerate() {
        let [p0, p1, p2] = tri.vertices;

        // GeoJSONのPolygonは始点と終点を一致させて閉じる（計4点）
        let ring = vec![
            vec![p0[0], p0[1]],
            vec![p1[0], p1[1]],
            vec![p2[0], p2[1]],
            vec![p0[0], p0[1]],
        ];

        let mut properties = tri.properties.clone().unwrap_or_else(JsonObject::new);
        properties.insert("triangle_id".to_string(), JsonValue::from(index));

        let feature = Feature {
            bbox: None,
            geometry: Some(Geometry::new(Value::Polygon(vec![ring]))),
            id: None,
            properties: Some(properties),
            foreign_members: None,
        };

        features.push(feature);
    }

    let collection = FeatureCollection {
        bbox: None,
        features,
        foreign_members,
    };

    let geojson_str = serde_json::to_string_pretty(&GeoJson::FeatureCollection(collection))
        .map_err(|e| format!("GeoJSONシリアライズエラー: {}", e))?;

    fs::write(output_path, geojson_str)
        .map_err(|e| format!("ファイル保存エラー ({:?}): {}", output_path, e))?;

    Ok(())
}