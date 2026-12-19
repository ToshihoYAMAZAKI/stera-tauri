use geojson::{Feature, GeoJson, JsonObject, JsonValue, Value};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

/// 押し出し処理用の三角形データ
struct ExtrudedTriangle {
    p0: [f64; 2],
    p1: [f64; 2],
    p2: [f64; 2],
    base_elevation: f64, // 地盤標高 (Z底面)
    building_height: f64, // 建物高さ (階数 * 3.3、未指定時は 3 * 3.3)
    category: String,
}

/// all_triangles.geojson を読み込み、指定された形式（"obj" または "dxf"）で3Dモデルを書き出す
pub fn export_triangles_to_3d(
    tri_geojson_path: &Path,
    save_path: &str,
    format: &str,
) -> Result<String, String> {
    let content = std::fs::read_to_string(tri_geojson_path)
        .map_err(|e| format!("三角メッシュファイルの読み込みに失敗: {}", e))?;

    let geojson_data: GeoJson = content
        .parse()
        .map_err(|e| format!("GeoJSONパースエラー: {}", e))?;

    let triangles = extract_extruded_triangles(&geojson_data)?;
    if triangles.is_empty() {
        return Err("出力対象の三角形データが空です。".to_string());
    }

    match format {
        "obj" => write_obj(&triangles, Path::new(save_path))?,
        "dxf" => write_dxf(&triangles, Path::new(save_path))?,
        _ => return Err(format!("未対応のメッシュ出力形式です: {}", format)),
    }

    Ok(format!(
        "{} 形式で3Dモデルを出力しました（{} 要素）",
        format.to_uppercase(),
        triangles.len()
    ))
}

/// GeoJSONから三角形座標と「標高」「屋上高さ」「階層」「建物種別」を抽出する
fn extract_extruded_triangles(geojson: &GeoJson) -> Result<Vec<ExtrudedTriangle>, String> {
    let mut result = Vec::new();

    if let GeoJson::FeatureCollection(collection) = geojson {
        for feature in &collection.features {
            if let Some(tri) = parse_triangle_feature(feature) {
                result.push(tri);
            }
        }
    }

    Ok(result)
}

fn parse_triangle_feature(feature: &Feature) -> Option<ExtrudedTriangle> {
    let geom = feature.geometry.as_ref()?;
    let rings = match &geom.value {
        Value::Polygon(r) => r,
        _ => return None,
    };

    let exterior = rings.first()?;
    if exterior.len() < 3 {
        return None;
    }

    let p0 = [exterior[0][0], exterior[0][1]];
    let p1 = [exterior[1][0], exterior[1][1]];
    let p2 = [exterior[2][0], exterior[2][1]];

    // 1. 地盤高さ（標高）を取得（未設定・無効値の場合は 0.0m）
    let base_elevation =
        extract_number_by_keys(&feature.properties, &["標高", "elevation"]).unwrap_or(0.0);

    // 2. 建物種別を取得（グループ名・レイヤ名・デフォルト階数判定用）
    let category = extract_category(&feature.properties);

    // 3. 立ち上げ高さを優先順位に従って決定
    //    ①「屋上高さ」があればその値
    //    ②「階層」があれば 階層 * 3.3
    //    ③ いずれも無ければ種別ごとのデフォルト階数 * 3.3（普通:2階, 堅ろう:3階, 無壁舎:1階）
    let building_height = determine_building_height(&feature.properties, &category);
    
    Some(ExtrudedTriangle {
        p0,
        p1,
        p2,
        base_elevation,
        building_height,
        category,
    })
}

/// 優先順位に基づき立ち上げ高さを計算する
fn determine_building_height(props: &Option<JsonObject>, category: &str) -> f64 {
    // ①「屋上高さ」が有効な正の数値であれば採用
    if let Some(roof_h) =
        extract_number_by_keys(props, &["屋上高さ", "roof_height"]).filter(|&h| h > 0.0)
        {
            return roof_h;
        }

    // ②「階層」（または「階数」）が有効な正の数値であれば 階層 * 3.3
    if let Some(floors) =
        extract_number_by_keys(props, &["階層", "階数", "floors", "story"]).filter(|f| *f > 0.0)
        {
            return floors * 3.3
        }

    // ③ いずれも無い場合のデフォルト階数（普通建物:2階, 堅ろう建物:3階, 無壁舎:1階）
    let default_floors = if category.contains("堅ろう") || category.contains("堅牢") {
        3.0
    } else if category.contains("無壁舎") {
        1.0
    } else {
        // 「普通建物」など
        2.0
    };
    default_floors * 3.3
}

/// 指定したキー候補の中から最初に見つかった数値を取得するヘルパー
fn extract_number_by_keys(props: &Option<JsonObject>, keys: &[&str]) -> Option<f64> {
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
                    if let Ok(parsed) = s.trim().parse::<f64>() {
                        if parsed.is_finite() {
                            return  Some(parsed);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    None
}


fn extract_category(props: &Option<JsonObject>) -> String {
    if let Some(map) = props {
        // 元の「種別」（"普通建物", "堅ろう建物", "普通無壁舎" 等）を優先して取得
        if let Some(JsonValue::String(s)) = map.get("種別") {
            if !s.trim().is_empty() {
                return s.clone();
            }
        }
        if let Some(JsonValue::String(s)) = map.get("building_category") {
            return s.clone();
        }
    }
    "普通建物".to_string()
}

/// 三角形の頂点順序が反時計回り（CCW）になるよう正規化する（法線方向を揃えるため）
fn ensure_ccw(p0: [f64; 2], p1: [f64; 2], p2: [f64; 2]) -> ([f64; 2], [f64; 2], [f64; 2]) {
    let cross = (p1[0] - p0[0]) * (p2[1] - p0[1]) - (p1[1] - p0[1]) * (p2[0] - p0[0]);
    if cross < 0.0 {
        (p0, p2, p1)
    } else {
        (p0, p1, p2)
    }
}

/// Wavefront OBJ (.obj) 形式で書き出し
/// ※ 平面直角座標系 (X:東, Y:北, Z:高さ) の右手系で出力します
/// /// Z底面 = 標高、Z上面 = 標高 + 立ち上げ高さ
fn write_obj(triangles: &[ExtrudedTriangle], output_path: &Path) -> Result<(), String> {
    let file = File::create(output_path)
        .map_err(|e| format!("OBJファイル作成エラー ({:?}): {}", output_path, e))?;
    let mut writer = BufWriter::new(file);

    // モデル全体の最小X・最小Yを算出してローカル原点オフセットにする（Zは標高をそのまま維持）
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    for tri in triangles {
        for p in [tri.p0, tri.p1, tri.p2] {
            if p[0] < min_x {
                min_x = p[0];
            }
            if p[1] < min_y {
                min_y = p[1];
            }
        }
    }
    if !min_x.is_finite() {
        min_x = 0.0;
    }
    if !min_y.is_finite() {
        min_y = 0.0;
    }

    writeln!(writer, "# Generated by 3D City Model Tool (OBJ)")
        .map_err(|e| format!("書き込みエラー: {}", e))?;
    writeln!(
        writer,
        "# Local Origin Offset (EPSG plane redtangular): X={:.4}, Y={:.4},Z=0.0000",
        min_x, min_y
    )
    .map_err(|e| format!("書き込みエラー: {}", e))?;

    let mut vertex_index: usize = 1; // OBJの頂点インデックスは1始まり
    let mut current_group = String::new();

    for tri in triangles {
        if current_group != tri.category {
            current_group = tri.category.clone();
            writeln!(writer, "g {}", current_group)
                .map_err(|e| format!("書き込みエラー: {}", e))?;
        }

        let (a, b, c) = ensure_ccw(tri.p0, tri.p1, tri.p2);
        let z_bottom = tri.base_elevation;
        let z_top = tri.base_elevation + tri.building_height;

        // 6頂点を出力（1〜3: 底面、4〜6: 上面）
        let verts = [
            [a[0] - min_x, a[1] - min_y, z_bottom], // v1
            [b[0] - min_x, b[1] - min_y, z_bottom], // v2
            [c[0] - min_x, c[1] - min_y, z_bottom], // v3
            [a[0] - min_x, a[1] - min_y, z_top],    // v4
            [b[0] - min_x, b[1] - min_y, z_top],    // v5
            [c[0] - min_x, c[1] - min_y, z_top],    // v6
        ];

        for v in &verts {
            writeln!(writer, "v {:.4} {:.4} {:.4}", v[0], v[1], v[2])
                .map_err(|e| format!("書き込みエラー: {}", e))?;
        }

        let v1 = vertex_index;
        let v2 = vertex_index + 1;
        let v3 = vertex_index + 2;
        let v4 = vertex_index + 3;
        let v5 = vertex_index + 4;
        let v6 = vertex_index + 5;

        // 上面（CCW -> +Z方向法線）
        writeln!(writer, "f {} {} {}", v4, v5, v6).map_err(|e| format!("書き込みエラー: {}", e))?;
        // 底面（CW -> -Z方向法線）
        writeln!(writer, "f {} {} {}", v1, v3, v2).map_err(|e| format!("書き込みエラー: {}", e))?;

        // 側面1 (a - b)
        writeln!(writer, "f {} {} {}", v1, v2, v5).map_err(|e| format!("書き込みエラー: {}", e))?;
        writeln!(writer, "f {} {} {}", v1, v5, v4).map_err(|e| format!("書き込みエラー: {}", e))?;

        // 側面2 (b - c)
        writeln!(writer, "f {} {} {}", v2, v3, v6).map_err(|e| format!("書き込みエラー: {}", e))?;
        writeln!(writer, "f {} {} {}", v2, v6, v5).map_err(|e| format!("書き込みエラー: {}", e))?;

        // 側面3 (c - a)
        writeln!(writer, "f {} {} {}", v3, v1, v4).map_err(|e| format!("書き込みエラー: {}", e))?;
        writeln!(writer, "f {} {} {}", v3, v4, v6).map_err(|e| format!("書き込みエラー: {}", e))?;

        vertex_index += 6;
    }

    writer.flush().map_err(|e| format!("フラッシュエラー: {}", e))?;
    Ok(())
}

/// AutoCAD DXF (.dxf) 形式で書き出し（3DFACE エンティティを使用）
/// ※ QGIS や CADソフトで 3Dポリゴンとして直接読み込めます
/// /// Z底面 = 標高、Z上面 = 標高 + 立ち上げ高さ
fn write_dxf(triangles: &[ExtrudedTriangle], output_path: &Path) -> Result<(), String> {
    let file = File::create(output_path)
        .map_err(|e| format!("DXFファイル作成エラー ({:?}): {}", output_path, e))?;
    let mut writer = BufWriter::new(file);

    // DXF ヘッダ・ENTITIESセクション開始
    writeln!(writer, "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1009\n0\nENDSEC")
        .map_err(|e| format!("書き込みエラー: {}", e))?;
    writeln!(writer, "0\nSECTION\n2\nENTITIES")
        .map_err(|e| format!("書き込みエラー: {}", e))?;

    for tri in triangles {
        let (a, b, c) = ensure_ccw(tri.p0, tri.p1, tri.p2);
        let z0 = tri.base_elevation;
        let z1 = tri.base_elevation + tri.building_height;
        let layer = &tri.category;

        let p1_bot = [a[0], a[1], z0];
        let p2_bot = [b[0], b[1], z0];
        let p3_bot = [c[0], c[1], z0];

        let p1_top = [a[0], a[1], z1];
        let p2_top = [b[0], b[1], z1];
        let p3_top = [c[0], c[1], z1];

        // 1. 上面（3DFACE）
        write_dxf_3dface(&mut writer, layer, p1_top, p2_top, p3_top, p3_top)?;
        // 2. 底面（3DFACE）
        write_dxf_3dface(&mut writer, layer, p1_bot, p3_bot, p2_bot, p2_bot)?;
        // 3. 側面3枚（四角形 3DFACE として出力）
        write_dxf_3dface(&mut writer, layer, p1_bot, p2_bot, p2_top, p1_top)?;
        write_dxf_3dface(&mut writer, layer, p2_bot, p3_bot, p3_top, p2_top)?;
        write_dxf_3dface(&mut writer, layer, p3_bot, p1_bot, p1_top, p3_top)?;
    }

    // DXF 終了
    writeln!(writer, "0\nENDSEC\n0\nEOF").map_err(|e| format!("書き込みエラー: {}", e))?;
    writer.flush().map_err(|e| format!("フラッシュエラー: {}", e))?;
    Ok(())
}

/// DXF の 3DFACE エンティティ1枚分を書き出すヘルパー
/// （三角形の場合は p3 と p4 に同じ座標を指定するのが DXF の標準仕様）
fn write_dxf_3dface<W: Write>(
    writer: &mut W,
    layer: &str,
    p1: [f64; 3],
    p2: [f64; 3],
    p3: [f64; 3],
    p4: [f64; 3],
) -> Result<(), String> {
    writeln!(
        writer,
        "0\n3DFACE\n8\n{}\n\
         10\n{:.4}\n20\n{:.4}\n30\n{:.4}\n\
         11\n{:.4}\n21\n{:.4}\n31\n{:.4}\n\
         12\n{:.4}\n22\n{:.4}\n32\n{:.4}\n\
         13\n{:.4}\n23\n{:.4}\n33\n{:.4}",
        layer,
        p1[0], p1[1], p1[2],
        p2[0], p2[1], p2[2],
        p3[0], p3[1], p3[2],
        p4[0], p4[1], p4[2]
    )
    .map_err(|e| format!("3DFACE書き込みエラー: {}", e))
}