use geojson::{GeoJson, JsonObject, Value};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerrainSummary {
    pub point_count: usize,
    pub triangle_count: usize,
    pub min_elevation: f64,
    pub max_elevation: f64,
    pub bounds_xy: [f64; 4], // [min_x, min_y, max_x, max_y]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerrainGridData {
    pub cols: usize,
    pub rows: usize,
    pub origin_x: f64,
    pub origin_y: f64,
    pub cell_size: f64,
    pub elevations: Vec<f64>, // rows * cols (NaN = 欠損/水域)
}

/// 拡張子に応じて GeoJSON または 基盤地図情報 DEM XML を自動判別して地形メッシュを生成
pub fn build_terrain_auto(
    input_path: &str,
    app_data_dir: &Path,
    grid_step_m: f64,
    clip_to_buildings: bool,
    epsg_code: &str,
) -> Result<TerrainSummary, String> {
    let lower = input_path.to_lowercase();
    let points = if lower.ends_with(".xml") {
        let zone = epsg_to_jpr_zone(epsg_code)?;
        parse_gsi_dem_xml_to_jpr(input_path, zone)?
    } else {
        load_points_from_geojson(input_path)?
    };

    build_terrain_from_points(points, app_data_dir, grid_step_m, clip_to_buildings)
}

/// 標高ポイントGeoJSONから [X, Y, Z] 点群を抽出
fn load_points_from_geojson(input_path: &str) -> Result<Vec<[f64; 3]>, String> {
    let content = fs::read_to_string(input_path)
        .map_err(|e| format!("標高ファイルの読み込みに失敗しました: {}", e))?;
    let geojson: GeoJson = content
        .parse()
        .map_err(|e| format!("GeoJSONパースエラー: {}", e))?;

    let mut points = Vec::new();
    if let GeoJson::FeatureCollection(fc) = geojson {
        for feat in &fc.features {
            if let Some(geom) = &feat.geometry {
                if let Value::Point(coords) = &geom.value {
                    if coords.len() >= 2 {
                        let z = if coords.len() >= 3 && coords[2].is_finite() {
                            coords[2]
                        } else {
                            extract_elev(&feat.properties).unwrap_or(0.0)
                        };
                        points.push([coords[0], coords[1], z]);
                    }
                }
            }
        }
    }

    if points.is_empty() {
        return Err("有効な標高ポイント（Point）が見つかりませんでした。".to_string());
    }
    Ok(points)
}

/// 基盤地図情報 DEM XML をパースし、平面直角座標系 (X:東, Y:北, Z:標高) の点群へ変換
fn parse_gsi_dem_xml_to_jpr(xml_path: &str, zone: u8) -> Result<Vec<[f64; 3]>, String> {
    let xml = fs::read_to_string(xml_path)
        .map_err(|e| format!("DEM XMLファイルの読み込みに失敗しました: {}", e))?;

    // 1. lowerCorner / upperCorner (緯度 経度)
    let lower_str = extract_xml_tag_text(&xml, "gml:lowerCorner")
        .ok_or_else(|| "DEM XML内に gml:lowerCorner が見つかりません".to_string())?;
    let upper_str = extract_xml_tag_text(&xml, "gml:upperCorner")
        .ok_or_else(|| "DEM XML内に gml:upperCorner が見つかりません".to_string())?;

    let lower_vals: Vec<f64> = lower_str
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect();
    let upper_vals: Vec<f64> = upper_str
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect();
    if lower_vals.len() < 2 || upper_vals.len() < 2 {
        return Err("lowerCorner / upperCorner の座標形式が不正です".to_string());
    }
    let (lat_min, lon_min) = (lower_vals[0], lower_vals[1]);
    let (lat_max, lon_max) = (upper_vals[0], upper_vals[1]);

    // 2. gml:high (max_col max_row)
    let high_str = extract_xml_tag_text(&xml, "gml:high")
        .ok_or_else(|| "DEM XML内に gml:high が見つかりません".to_string())?;
    let high_vals: Vec<usize> = high_str
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect();
    if high_vals.len() < 2 {
        return Err("gml:high の形式が不正です".to_string());
    }
    let cols = high_vals[0] + 1;
    let rows = high_vals[1] + 1;

    // 3. gml:startPoint (任意・省略時は 0 0)
    let (start_col, start_row) = extract_xml_tag_text(&xml, "gml:startPoint")
        .map(|s| {
            let v: Vec<usize> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            if v.len() >= 2 {
                (v[0], v[1])
            } else {
                (0, 0)
            }
        })
        .unwrap_or((0, 0));

    // 4. gml:tupleList のパース
    let tuple_text = extract_xml_tag_text(&xml, "gml:tupleList")
        .ok_or_else(|| "DEM XML内に gml:tupleList が見つかりません".to_string())?;

    let d_lon = (lon_max - lon_min) / (cols as f64);
    let d_lat = (lat_max - lat_min) / (rows as f64);

    let mut points = Vec::with_capacity(cols * rows);
    let mut cell_idx = start_row * cols + start_col;

    for line in tuple_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((_, val_str)) = trimmed.split_once(',') {
            if let Ok(elev) = val_str.trim().parse::<f64>() {
                if elev > -9000.0 && elev.is_finite() {
                    let r = cell_idx / cols;
                    let c = cell_idx % cols;
                    if r < rows {
                        let lat = lat_max - (r as f64 + 0.5) * d_lat;
                        let lon = lon_min + (c as f64 + 0.5) * d_lon;
                        let (east_x, north_y) = latlon_to_jpr_xy(lat, lon, zone);
                        points.push([east_x, north_y, elev]);
                    }
                }
            }
        }
        cell_idx += 1;
    }

    if points.is_empty() {
        return Err("DEM XML内に有効な標高データ（-9000m以上）が見つかりませんでした。".to_string());
    }

    Ok(points)
}

/// 共通処理: 平面直角座標系の点群 [X, Y, Z] から指定グリッド間隔の標高メッシュを生成して保存
pub fn build_terrain_from_points(
    points: Vec<[f64; 3]>,
    app_data_dir: &Path,
    grid_step_m: f64,
    clip_to_buildings: bool,
) -> Result<TerrainSummary, String> {
    if points.is_empty() {
        return Err("有効な標高ポイントがありません。".to_string());
    }

    // 範囲の決定（建物データ範囲でクリップする場合は futsu_quads.geojson 等から取得）
    let (mut min_x, mut min_y, mut max_x, mut max_y) = compute_points_bbox(&points);
    if clip_to_buildings {
        if let Some(b_bbox) = load_building_bbox(app_data_dir, 30.0) {
            min_x = min_x.max(b_bbox[0]);
            min_y = min_y.max(b_bbox[1]);
            max_x = max_x.min(b_bbox[2]);
            max_y = max_y.min(b_bbox[3]);
        }
    }

    if max_x <= min_x || max_y <= min_y {
        return Err("建物範囲と重なる有効な地形範囲がありません。".to_string());
    }

    let step = grid_step_m.clamp(1.0, 100.0);
    let cols = (((max_x - min_x) / step).ceil() as usize).max(2);
    let rows = (((max_y - min_y) / step).ceil() as usize).max(2);

    // 逆距離加重法（IDW）でグリッドに標高を割り当て
    let mut elevations = vec![f64::NAN; rows * cols];
    let search_radius_sq = (step * 2.5).powi(2);

    for r in 0..rows {
        let gy = min_y + (r as f64) * step;
        for c in 0..cols {
            let gx = min_x + (c as f64) * step;
            let mut w_sum = 0.0;
            let mut z_sum = 0.0;

            for p in &points {
                let dx = p[0] - gx;
                let dy = p[1] - gy;
                let d2 = dx * dx + dy * dy;
                if d2 < 1e-6 {
                    w_sum = 1.0;
                    z_sum = p[2];
                    break;
                }
                if d2 <= search_radius_sq {
                    let w = 1.0 / d2;
                    w_sum += w;
                    z_sum += w * p[2];
                }
            }

            if w_sum > 0.0 {
                elevations[r * cols + c] = z_sum / w_sum;
            }
        }
    }

    let grid = TerrainGridData {
        cols,
        rows,
        origin_x: min_x,
        origin_y: min_y,
        cell_size: step,
        elevations,
    };

    // 統計計算と三角形数のカウント
    let mut min_z = f64::INFINITY;
    let mut max_z = f64::NEG_INFINITY;
    let mut valid_pts = 0usize;
    for &z in &grid.elevations {
        if z.is_finite() {
            valid_pts += 1;
            if z < min_z {
                min_z = z;
            }
            if z > max_z {
                max_z = z;
            }
        }
    }
    if valid_pts == 0 {
        return Err(
            "グリッド補間後の有効標高点が0件です。グリッド間隔を広げて再試行してください。"
                .to_string(),
        );
    }

    let mut tri_count = 0usize;
    for r in 0..(rows - 1) {
        for c in 0..(cols - 1) {
            let z00 = grid.elevations[r * cols + c];
            let z10 = grid.elevations[r * cols + (c + 1)];
            let z01 = grid.elevations[(r + 1) * cols + c];
            let z11 = grid.elevations[(r + 1) * cols + (c + 1)];
            if z00.is_finite() && z10.is_finite() && z01.is_finite() {
                tri_count += 1;
            }
            if z10.is_finite() && z11.is_finite() && z01.is_finite() {
                tri_count += 1;
            }
        }
    }

    // AppDataに保存（3D書き出し時に参照）
    fs::create_dir_all(app_data_dir).map_err(|e| e.to_string())?;
    let save_json = serde_json::to_string(&grid).map_err(|e| e.to_string())?;
    fs::write(app_data_dir.join("terrain_grid.json"), save_json)
        .map_err(|e| format!("地形データの保存に失敗しました: {}", e))?;

    Ok(TerrainSummary {
        point_count: valid_pts,
        triangle_count: tri_count,
        min_elevation: min_z,
        max_elevation: max_z,
        bounds_xy: [
            min_x,
            min_y,
            min_x + (cols - 1) as f64 * step,
            min_y + (rows - 1) as f64 * step,
        ],
    })
}

/// 簡易XMLタグ内容抽出
fn extract_xml_tag_text<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open_pat = format!("<{}", tag);
    let start_open = xml.find(&open_pat)?;
    let after_open_bracket = xml[start_open..].find('>')? + start_open + 1;
    let close_pat = format!("</{}>", tag);
    let end_close = xml[after_open_bracket..].find(&close_pat)? + after_open_bracket;
    Some(&xml[after_open_bracket..end_close])
}

/// EPSGコード（EPSG:6669〜6687 / EPSG:2443〜2461）から平面直角座標系の系番号（1〜19）を取得
fn epsg_to_jpr_zone(epsg: &str) -> Result<u8, String> {
    let num_str = epsg
        .trim()
        .trim_start_matches("EPSG:")
        .trim_start_matches("epsg:");
    let code: u32 = num_str
        .parse()
        .map_err(|_| format!("不正なEPSGコードです: {}", epsg))?;

    match code {
        6669..=6687 => Ok((code - 6668) as u8), // JGD2011 平面直角座標系 I〜XIX系
        2443..=2461 => Ok((code - 2442) as u8), // JGD2000 平面直角座標系 I〜XIX系
        _ => Err(format!(
            "日本の平面直角座標系（EPSG:6669〜6687）を選択してください: {}",
            epsg
        )),
    }
}

/// 緯度・経度（度, GRS80）から日本の平面直角座標系 (X_東方向[m], Y_北方向[m]) へ変換（国土地理院 河瀬の式）
fn latlon_to_jpr_xy(lat_deg: f64, lon_deg: f64, zone: u8) -> (f64, f64) {
    // 1系〜19系の原点（緯度_度, 経度_度）
    const ORIGINS: [(f64, f64); 19] = [
        (33.0, 129.5),                // 1系
        (33.0, 131.0),                // 2系
        (36.0, 132.0 + 10.0 / 60.0),  // 3系
        (33.0, 133.5),                // 4系
        (36.0, 134.0 + 20.0 / 60.0),  // 5系
        (36.0, 136.0),                // 6系
        (36.0, 137.0 + 10.0 / 60.0),  // 7系（愛知・岐阜・三重・石川・富山）
        (36.0, 138.5),                // 8系
        (36.0, 139.0 + 50.0 / 60.0),  // 9系
        (40.0, 140.0 + 50.0 / 60.0),  // 10系
        (44.0, 140.25),               // 11系
        (44.0, 142.25),               // 12系
        (44.0, 144.25),               // 13系
        (26.0, 142.0),                // 14系
        (26.0, 127.5),                // 15系
        (26.0, 124.0),                // 16系
        (26.0, 131.0),                // 17系
        (20.0, 136.0),                // 18系
        (26.0, 154.0),                // 19系
    ];

    let (lat0_deg, lon0_deg) = ORIGINS[(zone.saturating_sub(1) as usize).min(18)];
    let phi = lat_deg.to_radians();
    let phi0 = lat0_deg.to_radians();
    let d_lam = (lon_deg - lon0_deg).to_radians();

    // GRS80 楕円体定数
    let a = 6378137.0_f64;
    let f = 1.0 / 298.257222101_f64;
    let m0 = 0.9999_f64;
    let n = f / (2.0 - f);

    let a0 = 1.0 + n.powi(2) / 4.0 + n.powi(4) / 64.0;
    let a1 = -1.5 * (n - n.powi(3) / 8.0);
    let a2 = (15.0 / 16.0) * (n.powi(2) - n.powi(4) / 4.0);
    let a3 = -(35.0 / 48.0) * n.powi(3);
    let a4 = (315.0 / 512.0) * n.powi(4);

    let alpha1 = 0.5 * n - (2.0 / 3.0) * n.powi(2) + (5.0 / 16.0) * n.powi(3) + (41.0 / 180.0) * n.powi(4);
    let alpha2 = (13.0 / 48.0) * n.powi(2) - (3.0 / 5.0) * n.powi(3) + (557.0 / 1440.0) * n.powi(4);
    let alpha3 = (61.0 / 240.0) * n.powi(3) - (103.0 / 140.0) * n.powi(4);
    let alpha4 = (49561.0 / 161280.0) * n.powi(4);

    let e_prime = 2.0 * n.sqrt() / (1.0 + n);
    let sin_phi = phi.sin();
    let t = (sin_phi.atanh() - e_prime * (e_prime * sin_phi).atanh()).sinh();
    let t_bar = (1.0 + t * t).sqrt();

    let xi_prime = (t / d_lam.cos()).atan();
    let eta_prime = (d_lam.sin() / t_bar).atanh();

    let xi = xi_prime
        + alpha1 * (2.0 * xi_prime).sin() * (2.0 * eta_prime).cosh()
        + alpha2 * (4.0 * xi_prime).sin() * (4.0 * eta_prime).cosh()
        + alpha3 * (6.0 * xi_prime).sin() * (6.0 * eta_prime).cosh()
        + alpha4 * (8.0 * xi_prime).sin() * (8.0 * eta_prime).cosh();

    let eta = eta_prime
        + alpha1 * (2.0 * xi_prime).cos() * (2.0 * eta_prime).sinh()
        + alpha2 * (4.0 * xi_prime).cos() * (4.0 * eta_prime).sinh()
        + alpha3 * (6.0 * xi_prime).cos() * (6.0 * eta_prime).sinh()
        + alpha4 * (8.0 * xi_prime).cos() * (8.0 * eta_prime).sinh();

    let a_bar = (m0 * a / (1.0 + n)) * a0;
    let s_phi0 = (m0 * a / (1.0 + n))
        * (a0 * phi0
            + a1 * (2.0 * phi0).sin()
            + a2 * (4.0 * phi0).sin()
            + a3 * (6.0 * phi0).sin()
            + a4 * (8.0 * phi0).sin());

    let x_north = a_bar * xi - s_phi0; // 測量系 X（北方向）
    let y_east = a_bar * eta;          // 測量系 Y（東方向）

    // GIS/CAD座標系（X: 東方向, Y: 北方向）で返す
    (y_east, x_north)
}

fn extract_elev(props: &Option<JsonObject>) -> Option<f64> {
    let map = props.as_ref()?;
    for key in ["標高", "elevation", "z", "DEM", "dem"] {
        if let Some(val) = map.get(key) {
            if let Some(n) = val.as_f64() {
                return Some(n);
            }
            if let Some(s) = val.as_str() {
                if let Ok(n) = s.trim().parse::<f64>() {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn compute_points_bbox(pts: &[[f64; 3]]) -> (f64, f64, f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in pts {
    if p[0] < min_x {
            min_x = p[0];
        }
        if p[1] < min_y {
            min_y = p[1];
        }
        if p[0] > max_x {
            max_x = p[0];
        }
        if p[1] > max_y {
            max_y = p[1];
        }
    }
    (min_x, min_y, max_x, max_y)
}

fn load_building_bbox(app_data_dir: &Path, buffer_m: f64) -> Option<[f64; 4]> {
    let path = app_data_dir.join("futsu_quads.geojson");
    let content = fs::read_to_string(path).ok()?;
    let geojson: GeoJson = content.parse().ok()?;
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    if let GeoJson::FeatureCollection(fc) = geojson {
        for feat in &fc.features {
            if let Some(geom) = &feat.geometry {
                if let Value::Polygon(rings) = &geom.value {
                    if let Some(ext) = rings.first() {
                        for c in ext {
                            if c[0] < min_x {
                                min_x = c[0];
                            }
                            if c[1] < min_y {
                                min_y = c[1];
                            }
                            if c[0] > max_x {
                                max_x = c[0];
                            }
                            if c[1] > max_y {
                                max_y = c[1];
                            }
                        }
                    }
                }
            }
        }
    }
    if min_x.is_finite() {
        Some([
            min_x - buffer_m,
            min_y - buffer_m,
            max_x + buffer_m,
            max_y + buffer_m,
        ])
    } else {
        None
    }
}

/// AppData の terrain_grid.json を読み込み、3D三角形リスト（反時計回り・上向き法線）を返す
pub fn load_terrain_triangles(app_data_dir: &Path) -> Result<Option<Vec<[[f64; 3]; 3]>>, String> {
    let path = app_data_dir.join("terrain_grid.json");
    if !path.exists() {
        return Ok(None);
    }

    let content = fs::read_to_string(&path)
        .map_err(|e| format!("terrain_grid.json 読み込みエラー: {}", e))?;
    let grid: TerrainGridData = serde_json::from_str(&content)
        .map_err(|e| format!("terrain_grid.json パースエラー: {}", e))?;

    let mut tris = Vec::with_capacity((grid.rows.saturating_sub(1)) * (grid.cols.saturating_sub(1)) * 2);

    for r in 0..grid.rows.saturating_sub(1) {
        let y0 = grid.origin_y + (r as f64) * grid.cell_size;
        let y1 = grid.origin_y + ((r + 1) as f64) * grid.cell_size;

        for c in 0..grid.cols.saturating_sub(1) {
            let x0 = grid.origin_x + (c as f64) * grid.cell_size;
            let x1 = grid.origin_x + ((c + 1) as f64) * grid.cell_size;

            let z00 = grid.elevations[r * grid.cols + c];
            let z10 = grid.elevations[r * grid.cols + (c + 1)];
            let z01 = grid.elevations[(r + 1) * grid.cols + c];
            let z11 = grid.elevations[(r + 1) * grid.cols + (c + 1)];

            // 左下三角形 (p00 -> p10 -> p01 : 反時計回りで+Z法線)
            if z00.is_finite() && z10.is_finite() && z01.is_finite() {
                tris.push([
                    [x0, y0, z00],
                    [x1, y0, z10],
                    [x0, y1, z01],
                ]);
            }
            // 右上三角形 (p10 -> p11 -> p01 : 反時計回りで+Z法線)
            if z10.is_finite() && z11.is_finite() && z01.is_finite() {
                tris.push([
                    [x1, y0, z10],
                    [x1, y1, z11],
                    [x0, y1, z01],
                ]);
            }
        }
    }

    if tris.is_empty() {
        Ok(None)
    } else {
        Ok(Some(tris))
    }
}
