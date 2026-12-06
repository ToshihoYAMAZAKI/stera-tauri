use geojson::{Feature, FeatureCollection, GeoJson, Geometry, JsonObject, JsonValue, Value};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Quad {
    pub vertices: [Point; 4],
    pub properties: Option<JsonObject>, // Optional properties for each quad
}

// 元のポリゴン座標と属性情報のペアを保持する内部用構造体
struct PolygonWithProps {
    ring: Vec<Point>,
    properties: Option<JsonObject>,
}

pub fn split_polygon_from_file(file_path: &Path) -> Result<(Vec<Quad>, Option<JsonObject>), String> {
    let content = fs::read_to_string(file_path)
        .map_err(|e| format!("ファイル読み込みエラー: {}", e))?;

    let geojson_data: GeoJson = content
        .parse()
        .map_err(|e| format!("GeoJSONパースエラー: {}", e))?;

    // ルート直下の "name": "建築物標高" なども保持する
    let foreign_members = match &geojson_data {
        GeoJson::FeatureCollection(c) => c.foreign_members.clone(),
        _ => None,
    };

    let polygons = extract_polygons_with_props(&geojson_data)?;

    let mut all_quads = Vec::new();
    for item in polygons {
        // ポリゴンごとに分割し、元の属性を渡す
        let quads = compute_quad_mesh(&item.ring, &item.properties)?;
        all_quads.extend(quads);
    }

    Ok((all_quads, foreign_members))
}

/// 多角形（外周リング）を耳切り法で三角形化し、各三角形を3つの四角形に分割する
fn compute_quad_mesh(polygon: &[Point], original_props: &Option<JsonObject>) -> Result<Vec<Quad>, String> {
    // GeoJSONの末尾重複点（始点と同じ終点）を除去
    let mut ring = polygon.to_vec();
    if ring.len() > 1 {
        let first = ring.first().unwrap();
        let last = ring.last().unwrap();
        if (first.x - last.x).abs() < 1e-12 && (first.y - last.y).abs() < 1e-12 {
            ring.pop();
        }
    }

    if ring.len() < 3 {
        return Err("有効な頂点数が3未満です".into());
    }

    // earcutr用のフラットな座標配列 [x0, y0, x1, y1, ...] を作成
    let mut flat_coords = Vec::with_capacity(ring.len() * 2);
    for p in &ring {
        flat_coords.push(p.x);
        flat_coords.push(p.y);
    }

    // 1. 耳切り法（Ear Clipping）で三角形の頂点インデックスを取得
    let hole_indices: Vec<usize> = vec![]; // 穴（内周リング）がある場合はここに開始インデックスを入れる
    let tri_indices = earcutr::earcut(&flat_coords, &hole_indices, 2)
        .map_err(|e| format!("三角形分割エラー: {:?}", e))?;

    // 2. 各三角形を3つの四角形に分割
    let mut quads = Vec::with_capacity(tri_indices.len());

    for chunk in tri_indices.chunks_exact(3) {
        let a = ring[chunk[0]];
        let b = ring[chunk[1]];
        let c = ring[chunk[2]];

        // 各辺の中点
        let m_ab = midpoint(a, b);
        let m_bc = midpoint(b, c);
        let m_ca = midpoint(c, a);

        // 三角形の重心
        let g = Point {
            x: (a.x + b.x + c.x) / 3.0,
            y: (a.y + b.y + c.y) / 3.0,
        };

        // 3つの四角形（反時計回り・時計回りの順序を統一）
        quads.push(Quad {
            vertices: [a, m_ab, g, m_ca],
            properties: original_props.clone(),
        });
        quads.push(Quad {
            vertices: [b, m_bc, g, m_ab],
            properties: original_props.clone(),
        });
        quads.push(Quad {
            vertices: [c, m_ca, g, m_bc],
            properties: original_props.clone(),
        });
    }

    Ok(quads)
}

fn midpoint(p1: Point, p2: Point) -> Point {
    Point {
        x: (p1.x + p2.x) / 2.0,
        y: (p1.y + p2.y) / 2.0,
    }
}

// --- GeoJSON抽出処理 ---
fn extract_polygons_with_props(geojson: &GeoJson) -> Result<Vec<PolygonWithProps>, String> {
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
    if result.is_empty() {
        return Err("GeoJSON内に有効なPolygonデータが見つかりません".into());
    }
    Ok(result)
}

fn collect_from_geometry(geom: &Geometry, props: &Option<JsonObject>, result: &mut Vec<PolygonWithProps>,) {
    match &geom.value {
        Value::Polygon(rings) => {
            if let Some(exterior) = rings.first() {
                let ring: Vec<Point> = exterior
                    .iter()
                    .map(|c| Point { x: c[0], y: c[1] })
                    .collect();
                result.push(PolygonWithProps {
                    ring,
                    properties: props.clone(),
                });
            }
        }
        Value::MultiPolygon(polys) => {
            for rings in polys {
                if let Some(exterior) = rings.first() {
                    result.push(PolygonWithProps {
                        ring:
                        exterior
                            .iter()
                            .map(|c| Point { x: c[0], y: c[1] })
                            .collect(),
                        properties: props.clone(),
                    });
                }
            }
        }
        _ => {}
    }
}

/// 分割後の四角形リストをGeoJSONファイルとして保存する
pub fn save_quads_as_geojson(quads: &[Quad],foreign_members: Option<JsonObject>, output_path: &Path) -> Result<(), String> {
    let mut features = Vec::with_capacity(quads.len());

    for (index, quad) in quads.iter().enumerate() {
        let [p0, p1, p2, p3] = quad.vertices;

        // GeoJSONのPolygonは「始点と終点を一致させて閉じる（計5点）」のが仕様
        let ring = vec![
            vec![p0.x, p0.y],
            vec![p1.x, p1.y],
            vec![p2.x, p2.y],
            vec![p3.x, p3.y],
            vec![p0.x, p0.y], // 始点に戻って閉じる
        ];

        // 各四角形に連番IDなどのプロパティを付与（QGIS等での確認に便利）
        // let mut properties = JsonObject::new();
        // ★元の属性をコピーし、そこに quad_id を追加する
        let mut properties = quad.properties.clone().unwrap_or_else(JsonObject::new);
        properties.insert("quad_id".to_string(), JsonValue::from(index));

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

    // GeoJSON文字列へシリアライズ（整形出力）
    let geojson_str = serde_json::to_string_pretty(&GeoJson::FeatureCollection(collection))
        .map_err(|e| format!("GeoJSONシリアライズエラー: {}", e))?;

    // ファイルへ書き込み
    fs::write(output_path, geojson_str)
        .map_err(|e| format!("ファイル保存エラー ({:?}): {}", output_path, e))?;

    Ok(())
}