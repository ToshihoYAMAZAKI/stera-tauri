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
    pub elevations: Vec<Option<f64>>, // rows * cols
    #[serde(default)]
    pub is_water: Vec<bool>,          // rows * cols (true = 水域セル)
}

impl TerrainGridData {
    /// 指定座標 (x, y) の地形標高を双線形補間で取得する（範囲外・欠損セルは None）
        pub fn sample_elevation(&self, x: f64, y: f64) -> Option<f64> {
        if self.cols < 2 || self.rows < 2 || self.cell_size <= 0.0 {
            return None;
        }

        let fx = (x - self.origin_x) / self.cell_size;
        let fy = (y - self.origin_y) / self.cell_size;

        if fx < 0.0 || fy < 0.0 || fx > (self.cols - 1) as f64 || fy > (self.rows - 1) as f64 {
            return None;
        }

        let c0 = (fx.floor() as usize).min(self.cols - 2);
        let r0 = (fy.floor() as usize).min(self.rows - 2);
        let c1 = c0 + 1;
        let r1 = r0 + 1;

        let tx = (fx - c0 as f64).clamp(0.0, 1.0);
        let ty = (fy - r0 as f64).clamp(0.0, 1.0);

        let z00 = self.elevations[r0 * self.cols + c0];
        let z10 = self.elevations[r0 * self.cols + c1];
        let z01 = self.elevations[r1 * self.cols + c0];
        let z11 = self.elevations[r1 * self.cols + c1];

        match (z00, z10, z01, z11) {
            (Some(v00), Some(v10), Some(v01), Some(v11)) => {
                let z0 = v00 * (1.0 - tx) + v10 * tx;
                let z1 = v01 * (1.0 - tx) + v11 * tx;
                Some(z0 * (1.0 - ty) + z1 * ty)
            }
            _ => {
                let valid: Vec<f64> = [z00, z10, z01, z11].into_iter().flatten().collect();
                if valid.is_empty() {
                    None
                } else {
                    Some(valid.iter().sum::<f64>() / valid.len() as f64)
                }
            }
        }
    }


    /// ポリゴン頂点群および重心の標高をサンプリングし、地面から浮かないよう最低標高を返す
    pub fn sample_footprint_ground_z(&self, pts: &[[f64; 2]]) -> Option<f64> {
        if pts.is_empty() {
            return None;
        }
        let mut min_z = f64::INFINITY;
        let mut sum_x = 0.0;
        let mut sum_y = 0.0;

        for p in pts {
            sum_x += p[0];
            sum_y += p[1];
            if let Some(z) = self.sample_elevation(p[0], p[1]) {
                if z < min_z {
                    min_z = z;
                }
            }
        }

        // 重心点も合わせてサンプリング
        let cx = sum_x / pts.len() as f64;
        let cy = sum_y / pts.len() as f64;
        if let Some(cz) = self.sample_elevation(cx, cy) {
            if cz < min_z {
                min_z = cz;
            }
        }

        if min_z.is_finite() {
            Some(min_z)
        } else {
            None
        }
    }
}

/// AppData の terrain_grid.json を構造体として読み込む（存在しない場合は Ok(None)）
pub fn load_terrain_grid(app_data_dir: &Path) -> Result<Option<TerrainGridData>, String> {
    let path = app_data_dir.join("terrain_grid.json");
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(&path)
        .map_err(|e| format!("terrain_grid.json 読み込みエラー: {}", e))?;
    let grid: TerrainGridData = serde_json::from_str(&content)
        .map_err(|e| format!("terrain_grid.json パースエラー: {}", e))?;
    Ok(Some(grid))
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

    // 1. 陸地セルの補間（元データ点の近傍 step * 1.6 以内を陸地とみなす）
    let mut elevations: Vec<Option<f64>> = vec![None; rows * cols];
    let mut is_water: Vec<bool> = vec![false; rows * cols];
    let land_radius_sq = (step * 1.6).powi(2);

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
                if d2 <= land_radius_sq {
                    let w = 1.0 / d2;
                    w_sum += w;
                    z_sum += w * p[2];
                }
            }

            if w_sum > 0.0 {
                let val = z_sum / w_sum;
                if val.is_finite() {
                    elevations[r * cols + c] = Some(val);
                    is_water[r * cols + c] = false;
                }
            } else {
                // 元データが無い箇所は水域セルとしてマーク
                is_water[r * cols + c] = true;
            }
        }
    }

    // 2. 水域セルの水位補間（周囲の陸地セルのうち低い方の標高を優先して水面高さを算出）
    let land_samples: Vec<[f64; 3]> = (0..rows)
        .flat_map(|r| {
            let gy = min_y + (r as f64) * step;
            let elev_ref = &elevations;
            let water_ref = &is_water;
            (0..cols).filter_map(move |c| {
                let idx = r * cols + c;
                if !water_ref[idx] {
                    elev_ref[idx].map(|z| [min_x + (c as f64) * step, gy, z])
                } else {
                    None
                }
            })
        })
        .collect();

    if !land_samples.is_empty() {
        let fallback_min_z = land_samples
            .iter()
            .map(|p| p[2])
            .fold(f64::INFINITY, f64::min);

        for r in 0..rows {
            let gy = min_y + (r as f64) * step;
            for c in 0..cols {
                let idx = r * cols + c;
                if is_water[idx] {
                    let gx = min_x + (c as f64) * step;
                    // 最も近い陸地12点を抽出
                    let mut near: Vec<(f64, f64)> = land_samples
                        .iter()
                        .map(|p| {
                            let d2 = (p[0] - gx).powi(2) + (p[1] - gy).powi(2);
                            (d2, p[2])
                        })
                        .collect();
                    near.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                    near.truncate(12);

                    // 岸辺の低い方の標高（下位半分）から水面高さを決定（陸地よりわずかに下げる）
                    near.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                    let take_n = (near.len() / 2).max(1);
                    let avg_shore_z =
                        near.iter().take(take_n).map(|x| x.1).sum::<f64>() / (take_n as f64);

                    let water_z = if avg_shore_z.is_finite() {
                        (avg_shore_z - 0.15).max(fallback_min_z - 0.5)
                    } else {
                        fallback_min_z
                    };
                    elevations[idx] = Some(water_z);
                }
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
        is_water,
    };

    // 統計計算と三角形数のカウント
    let mut min_z = f64::INFINITY;
    let mut max_z = f64::NEG_INFINITY;
    let mut valid_pts = 0usize;
    for z_opt in &grid.elevations {
        if let Some(z) = z_opt {
            if z.is_finite() {
                valid_pts += 1;
                if *z < min_z {
                    min_z = *z;
                }
                if *z > max_z {
                    max_z = *z;
                }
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
            if z00.is_some() && z10.is_some() && z01.is_some() {
                tri_count += 1;
            }
            if z10.is_some() && z11.is_some() && z01.is_some() {
                tri_count += 1;
            }
        }
    }

    // AppDataに保存（古い地形ファイルが残っていれば先に削除して完全に置き換える）
    fs::create_dir_all(app_data_dir).map_err(|e| e.to_string())?;
    let terrain_out_path = app_data_dir.join("terrain_grid.json");
    if terrain_out_path.exists() {
        let _ = fs::remove_file(&terrain_out_path);
    }
    let save_json = serde_json::to_string(&grid).map_err(|e| e.to_string())?;
    fs::write(&terrain_out_path, save_json)
        .map_err(|e| format!("地形データの保存に失敗しました: {}", e))?;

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

#[allow(dead_code)]
pub struct TerrainAndWaterTriangles {
    pub land_tris: Vec<[[f64; 3]; 3]>,
    pub water_tris: Vec<[[f64; 3]; 3]>,
}

/// AppData の terrain_grid.json を読み込み、陸地三角形と水面三角形を分けて返す
pub fn load_terrain_and_water_triangles(
    app_data_dir: &Path,
) -> Result<Option<TerrainAndWaterTriangles>, String> {
    let path = app_data_dir.join("terrain_grid.json");
    if !path.exists() {
        return Ok(None);
    }

    let content = fs::read_to_string(&path)
        .map_err(|e| format!("terrain_grid.json 読み込みエラー: {}", e))?;
    let grid: TerrainGridData = serde_json::from_str(&content)
        .map_err(|e| format!("terrain_grid.json パースエラー: {}", e))?;

    let mut land_tris = Vec::new();
    let mut water_tris = Vec::new();

    for r in 0..grid.rows.saturating_sub(1) {
        let y0 = grid.origin_y + (r as f64) * grid.cell_size;
        let y1 = grid.origin_y + ((r + 1) as f64) * grid.cell_size;

        for c in 0..grid.cols.saturating_sub(1) {
            let x0 = grid.origin_x + (c as f64) * grid.cell_size;
            let x1 = grid.origin_x + ((c + 1) as f64) * grid.cell_size;

            let i00 = r * grid.cols + c;
            let i10 = r * grid.cols + (c + 1);
            let i01 = (r + 1) * grid.cols + c;
            let i11 = (r + 1) * grid.cols + (c + 1);

            let w00 = grid.is_water.get(i00).copied().unwrap_or(false);
            let w10 = grid.is_water.get(i10).copied().unwrap_or(false);
            let w01 = grid.is_water.get(i01).copied().unwrap_or(false);
            let w11 = grid.is_water.get(i11).copied().unwrap_or(false);

            if let (Some(v00), Some(v10), Some(v01)) =
                (grid.elevations[i00], grid.elevations[i10], grid.elevations[i01])
            {
                let tri = [[x0, y0, v00], [x1, y0, v10], [x0, y1, v01]];
                // 3頂点のうち2点以上が水域なら水面三角形、それ以外は陸地三角形
                if (w00 as u8 + w10 as u8 + w01 as u8) >= 2 {
                    water_tris.push(tri);
                } else {
                    land_tris.push(tri);
                }
            }

            if let (Some(v10), Some(v11), Some(v01)) =
                (grid.elevations[i10], grid.elevations[i11], grid.elevations[i01])
            {
                let tri = [[x1, y0, v10], [x1, y1, v11], [x0, y1, v01]];
                if (w10 as u8 + w11 as u8 + w01 as u8) >= 2 {
                    water_tris.push(tri);
                } else {
                    land_tris.push(tri);
                }
            }
        }
    }

    if land_tris.is_empty() && water_tris.is_empty() {
        Ok(None)
    } else {
        Ok(Some(TerrainAndWaterTriangles {
            land_tris,
            water_tris,
        }))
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

    let mut tris = Vec::with_capacity(
        (grid.rows.saturating_sub(1)) * (grid.cols.saturating_sub(1)) * 2,
    );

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

            if let (Some(v00), Some(v10), Some(v01)) = (z00, z10, z01) {
                tris.push([[x0, y0, v00], [x1, y0, v10], [x0, y1, v01]]);
            }
            if let (Some(v10), Some(v11), Some(v01)) = (z10, z11, z01) {
                tris.push([[x1, y0, v10], [x1, y1, v11], [x0, y1, v01]]);
            }
        }
    }

    if tris.is_empty() {
        Ok(None)
    } else {
        Ok(Some(tris))
    }
}

use std::io::{BufWriter, Write};

/// 生成済みの terrain_grid.json を読み込み、指定された3D形式（dae/gml/ifc/obj/dxf）で地形単体を出力する
pub fn export_terrain_only_to_3d(
    app_data_dir: &Path,
    save_path: &str,
    format: &str,
    epsg_code: &str,
    terrain_color: &str,
) -> Result<String, String> {
    let data = load_terrain_and_water_triangles(app_data_dir)?
        .ok_or_else(|| "地形メッシュが生成されていません。先に「地形メッシュを生成」を実行してください。".to_string())?;

    let land_tris = &data.land_tris;
    let water_tris = &data.water_tris;

    // 全体のローカル原点オフセット（min_x, min_y）を算出
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    for tri in land_tris.iter().chain(water_tris.iter()) {
        for v in tri {
            if v[0] < min_x { min_x = v[0]; }
            if v[1] < min_y { min_y = v[1]; }
        }
    }
    if !min_x.is_finite() { min_x = 0.0; }
    if !min_y.is_finite() { min_y = 0.0; }

    let out_path = Path::new(save_path);
    match format {
        "dae" => write_terrain_collada(land_tris, water_tris, min_x, min_y, terrain_color, out_path)?,
        "gml" => write_terrain_citygml(land_tris, water_tris, epsg_code, out_path)?,
        "ifc" => write_terrain_ifc(land_tris, water_tris, min_x, min_y, terrain_color, out_path)?,
        "obj" => write_terrain_obj(land_tris, water_tris, min_x, min_y, out_path)?,
        "dxf" => write_terrain_dxf(land_tris, water_tris, min_x, min_y, out_path)?,
        _ => return Err(format!("未対応のファイル形式です: {}", format)),
    }

    Ok(format!(
        "{} 形式で地形モデルを出力しました（陸地: {} 面 / 水面: {} 面）",
        format.to_uppercase(),
        land_tris.len(),
        water_tris.len()
    ))
}

fn parse_hex_rgb(hex: &str) -> [f64; 3] {
    let c = hex.trim().trim_start_matches('#');
    if c.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&c[0..2], 16),
            u8::from_str_radix(&c[2..4], 16),
            u8::from_str_radix(&c[4..6], 16),
        ) {
            return [r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0];
        }
    }
    [0.55, 0.62, 0.43]
}

// --- 1. COLLADA (.dae) ---
fn write_terrain_collada(
    land_tris: &[[[f64; 3]; 3]],
    water_tris: &[[[f64; 3]; 3]],
    min_x: f64,
    min_y: f64,
    terrain_color: &str,
    out_path: &Path,
) -> Result<(), String> {
    let file = fs::File::create(out_path).map_err(|e| format!("COLLADA作成エラー: {}", e))?;
    let mut w = BufWriter::new(file);
    let [tr, tg, tb] = parse_hex_rgb(terrain_color);

    writeln!(
        w,
        r##"<?xml version="1.0" encoding="utf-8"?>
<COLLADA xmlns="http://collada.org" version="1.4.1">
  <asset>
    <contributor><authoring_tool>3D City Model Tool</authoring_tool><comments>Local Origin Offset: X={:.4}, Y={:.4}, Z=0.0000</comments></contributor>
    <unit name="meter" meter="1"/><up_axis>Z_UP</up_axis>
  </asset>
  <library_effects>
    <effect id="mat-terrain-fx"><profile_COMMON><technique sid="common"><lambert><diffuse><color>{:.4} {:.4} {:.4} 1.0</color></diffuse></lambert></technique></profile_COMMON></effect>
    <effect id="mat-water-fx"><profile_COMMON><technique sid="common"><lambert><diffuse><color>0.3569 0.6078 0.8353 1.0</color></diffuse></lambert></technique></profile_COMMON></effect>
  </library_effects>
  <library_materials>
    <material id="mat-terrain" name="TerrainMaterial"><instance_effect url="#mat-terrain-fx"/></material>
    <material id="mat-water" name="WaterMaterial"><instance_effect url="#mat-water-fx"/></material>
  </library_materials>
  <library_geometries>"##,
        min_x, min_y, tr, tg, tb
    ).map_err(|e| e.to_string())?;

    let write_geom = |w: &mut BufWriter<fs::File>, id: &str, name: &str, mat: &str, tris: &[[[f64; 3]; 3]]| -> Result<(), String> {
        let v_count = tris.len() * 3;
        writeln!(
            w,
            r##"    <geometry id="{}" name="{}"><mesh><source id="{}-pos"><float_array id="{}-arr" count="{}">"##,
            id, name, id, id, v_count * 3
        ).map_err(|e| e.to_string())?;
        for tri in tris {
            for v in tri {
                write!(w, "{:.4} {:.4} {:.4} ", v[0] - min_x, v[1] - min_y, v[2]).map_err(|e| e.to_string())?;
            }
        }
        writeln!(
            w,
            r##"</float_array><technique_common><accessor source="#{}-arr" count="{}" stride="3"><param name="X" type="float"/><param name="Y" type="float"/><param name="Z" type="float"/></accessor></technique_common></source>
      <vertices id="{}-vtx"><input semantic="POSITION" source="#{}-pos"/></vertices>
      <triangles material="{}" count="{}"><input semantic="VERTEX" source="#{}-vtx" offset="0"/><p>"##,
            id, v_count, id, id, mat, tris.len(), id
        ).map_err(|e| e.to_string())?;
        for i in 0..v_count {
            write!(w, "{} ", i).map_err(|e| e.to_string())?;
        }
        writeln!(w, "</p></triangles></mesh></geometry>").map_err(|e| e.to_string())
    };

    if !land_tris.is_empty() {
        write_geom(&mut w, "geom-terrain", "Terrain", "mat-terrain", land_tris)?;
    }
    if !water_tris.is_empty() {
        write_geom(&mut w, "geom-water", "Water", "mat-water", water_tris)?;
    }

    writeln!(w, "  </library_geometries>\n  <library_visual_scenes>\n    <visual_scene id=\"Scene\" name=\"Scene\">").map_err(|e| e.to_string())?;
    if !land_tris.is_empty() {
        writeln!(w, r##"      <node id="node-terrain" name="Terrain" type="NODE"><instance_geometry url="#geom-terrain"><bind_material><technique_common><instance_material symbol="mat-terrain" target="#mat-terrain"/></technique_common></bind_material></instance_geometry></node>"##).map_err(|e| e.to_string())?;
    }
    if !water_tris.is_empty() {
        writeln!(w, r##"      <node id="node-water" name="Water" type="NODE"><instance_geometry url="#geom-water"><bind_material><technique_common><instance_material symbol="mat-water" target="#mat-water"/></technique_common></bind_material></instance_geometry></node>"##).map_err(|e| e.to_string())?;
    }
    writeln!(w, "    </visual_scene>\n  </library_visual_scenes>\n  <scene><instance_visual_scene url=\"#Scene\"/></scene>\n</COLLADA>").map_err(|e| e.to_string())?;
    w.flush().map_err(|e| e.to_string())
}

// --- 2. CityGML (.gml) ---
fn write_terrain_citygml(
    land_tris: &[[[f64; 3]; 3]],
    water_tris: &[[[f64; 3]; 3]],
    epsg_code: &str,
    out_path: &Path,
) -> Result<(), String> {
    let file = fs::File::create(out_path).map_err(|e| format!("CityGML作成エラー: {}", e))?;
    let mut w = BufWriter::new(file);
    let epsg_num = epsg_code.trim_start_matches("EPSG:");

    writeln!(
        w,
        r#"<?xml version="1.0" encoding="utf-8"?>
<core:CityModel xmlns:core="http://opengis.net" xmlns:dem="http://opengis.net" xmlns:wtr="http://opengis.net" xmlns:gml="http://opengis.net">
  <gml:name>3D Terrain Model</gml:name>
  <gml:boundedBy><gml:Envelope srsName="urn:ogc:def:crs:EPSG::{}" srsDimension="3"/></gml:boundedBy>"#,
        epsg_num
    ).map_err(|e| e.to_string())?;

    if !land_tris.is_empty() {
        writeln!(w, r#"  <core:cityObjectMember><dem:ReliefFeature gml:id="terrain_relief"><gml:name>Terrain</gml:name><dem:lod>1</dem:lod><dem:reliefComponent><dem:TINRelief gml:id="terrain_tin"><dem:lod>1</dem:lod><dem:tin><gml:TriangulatedSurface><gml:trianglePatches>"#).map_err(|e| e.to_string())?;
        for tri in land_tris {
            writeln!(
                w,
                "    <gml:Triangle><gml:exterior><gml:LinearRing><gml:posList srsDimension=\"3\">{:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4}</gml:posList></gml:LinearRing></gml:exterior></gml:Triangle>",
                tri[0][0], tri[0][1], tri[0][2], tri[1][0], tri[1][1], tri[1][2], tri[2][0], tri[2][1], tri[2][2], tri[0][0], tri[0][1], tri[0][2]
            ).map_err(|e| e.to_string())?;
        }
        writeln!(w, "  </gml:trianglePatches></gml:TriangulatedSurface></dem:tin></dem:TINRelief></dem:reliefComponent></dem:ReliefFeature></core:cityObjectMember>").map_err(|e| e.to_string())?;
    }

    if !water_tris.is_empty() {
        writeln!(w, r#"  <core:cityObjectMember><wtr:WaterBody gml:id="water_body"><gml:name>Water</gml:name><wtr:lod1MultiSurface><gml:MultiSurface>"#).map_err(|e| e.to_string())?;
        for (i, tri) in water_tris.iter().enumerate() {
            writeln!(
                w,
                "    <gml:surfaceMember><gml:Polygon gml:id=\"water_poly_{}\"><gml:exterior><gml:LinearRing><gml:posList srsDimension=\"3\">{:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4}</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember>",
                i, tri[0][0], tri[0][1], tri[0][2], tri[1][0], tri[1][1], tri[1][2], tri[2][0], tri[2][1], tri[2][2], tri[0][0], tri[0][1], tri[0][2]
            ).map_err(|e| e.to_string())?;
        }
        writeln!(w, "  </gml:MultiSurface></wtr:lod1MultiSurface></wtr:WaterBody></core:cityObjectMember>").map_err(|e| e.to_string())?;
    }

    writeln!(w, "</core:CityModel>").map_err(|e| e.to_string())?;
    w.flush().map_err(|e| e.to_string())
}

// --- 3. IFC (.ifc) ---
fn write_terrain_ifc(
    land_tris: &[[[f64; 3]; 3]],
    water_tris: &[[[f64; 3]; 3]],
    min_x: f64,
    min_y: f64,
    terrain_color: &str,
    out_path: &Path,
) -> Result<(), String> {
    let file = fs::File::create(out_path).map_err(|e| format!("IFC作成エラー: {}", e))?;
    let mut w = BufWriter::new(file);
    let [tr, tg, tb] = parse_hex_rgb(terrain_color);

    writeln!(
        w,
        "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');\n\
FILE_NAME('terrain_model.ifc','2026-01-01T00:00:00',(''),(''),'3D City Model Tool','3D City Model Tool','');\n\
FILE_SCHEMA(('IFC2X3'));\nENDSEC;\nDATA;\n\
#1=IFCPERSON($,$,'User',$,$,$,$,$);\n\
#2=IFCORGANIZATION($,'Organization',$,$,$);\n\
#3=IFCPERSONANDORGANIZATION(#1,#2,$);\n\
#4=IFCAPPLICATION(#2,'1.0','3D City Model Tool','3DCityModelTool');\n
#5=IFCOWNERHISTORY(#3,#4,$,.ADDED.,$,#3,#4,0);\n
#6=IFCDIRECTION((1.,0.,0.));\n
#7=IFCDIRECTION((0.,1.,0.));\n
#8=IFCDIRECTION((0.,0.,1.));\n
#9=IFCCARTESIANPOINT((0.,0.,0.));\n
#10=IFCAXIS2PLACEMENT3D(#9,#8,#6);\n
#11=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#10,$);\n
#12=IFCSIUNIT(,.LENGTHUNIT.,$,.METRE.);\n
#13=IFCSIUNIT(,.AREAUNIT.,$,.SQUARE_METRE.);\n
#14=IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);\n
#15=IFCUNITASSIGNMENT((#12,#13,#14));\n
#16=IFCPROJECT('0000000000000000000001',#5,'TerrainModel',$,$,$,$,(#11),#15);\n
#17=IFCLOCALPLACEMENT($,#10);\n
#18=IFCSITE('0000000000000000000002',#5,'Site',$,$,#17,$,$,.ELEMENT.,$,$,$,$,$);\n
#20=IFCRELAGGREGATES('0000000000000000000004',#5,$,$,#16,(#18));"
).map_err(|e| e.to_string())?;
let mut eid: usize = 100;
let mut site_elements = Vec::new();
let mut write_surface_proxy = |name: &str, guid: &str, rgb: [f64; 3], tris: &[[[f64; 3]; 3]]| -> Result<(), String> {
let col_id = eid; eid += 1;
writeln!(w, "#{}=IFCCOLOURRGB('{}',{:.4},{:.4},{:.4});", col_id, name, rgb[0], rgb[1], rgb[2]).map_err(|e| e.to_string())?;
let shd_id = eid; eid += 1;
writeln!(w, "#{}=IFCSURFACESTYLESHADING(#{});", shd_id, col_id).map_err(|e| e.to_string())?;
let sst_id = eid; eid += 1;
writeln!(w, "#{}=IFCSURFACESTYLE('{}',.BOTH.,(#{}));", sst_id, name, shd_id).map_err(|e| e.to_string())?;
let psa_id = eid; eid += 1;
writeln!(w, "#{}=IFCPRESENTATIONSTYLEASSIGNMENT((#{}));", psa_id, sst_id).map_err(|e| e.to_string())?;
let mut face_ids = Vec::with_capacity(tris.len());
for tri in tris {
let mut pt_ids = [0usize; 3];
for (k, v) in tri.iter().enumerate() {
let p_id = eid; eid += 1;
writeln!(w, "#{}=IFCCARTESIANPOINT(({:.4},{:.4},{:.4}));", p_id, v[0] - min_x, v[1] - min_y, v[2]).map_err(|e| e.to_string())?;
pt_ids[k] = p_id;
}
let poly_id = eid; eid += 1;
writeln!(w, "#{}=IFCPOLYLOOP((#{},#{},#{}));", poly_id, pt_ids[0], pt_ids[1], pt_ids[2]).map_err(|e| e.to_string())?;
let bnd_id = eid; eid += 1;
writeln!(w, "#{}=IFCFACEOUTERBOUND(#{},.T.);", bnd_id, poly_id).map_err(|e| e.to_string())?;
let f_id = eid; eid += 1;
writeln!(w, "#{}=IFCFACE((#{}));", f_id, bnd_id).map_err(|e| e.to_string())?;
face_ids.push(format!("#{}", f_id));
}
let shell_id = eid; eid += 1;
writeln!(w, "#{}=IFCOPENSHELL(({}));", shell_id, face_ids.join(",")).map_err(|e| e.to_string())?;
let sbsm_id = eid; eid += 1;
writeln!(w, "#{}=IFCSHELLBASEDSURFACEMODEL((#{}));", sbsm_id, shell_id).map_err(|e| e.to_string())?;
let sty_id = eid; eid += 1;
writeln!(w, "#{}=IFCSTYLEDITEM(#{},(#{}),$);", sty_id, sbsm_id, psa_id).map_err(|e| e.to_string())?;
let rep_id = eid; eid += 1;
writeln!(w, "#{}=IFCSHAPEREPRESENTATION(#11,'Body','SurfaceModel',(#{}));", rep_id, sbsm_id).map_err(|e| e.to_string())?;
let pds_id = eid; eid += 1;
writeln!(w, "#{}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{}));", pds_id, rep_id).map_err(|e| e.to_string())?;
let prx_id = eid; eid += 1;
writeln!(w, "#{}=IFCBUILDINGELEMENTPROXY('{}',#5,'{}',$,$,#17,#{},$,.ELEMENT.);", prx_id, guid, name, pds_id).map_err(|e| e.to_string())?;
site_elements.push(format!("#{}", prx_id));
Ok(())
};
if !land_tris.is_empty() {
write_surface_proxy("Terrain", "0000000000000000000010", [tr, tg, tb], land_tris)?;
}
if !water_tris.is_empty() {
write_surface_proxy("Water", "0000000000000000000011", [0.3569, 0.6078, 0.8353], water_tris)?;
}
writeln!(
w,
"#{}=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000006',#5,$,$,({}),#18);\nENDSEC;\nEND-ISO-10303-21;",
eid,
site_elements.join(",")
).map_err(|e| e.to_string())?;
w.flush().map_err(|e| e.to_string())
}
// --- 4. Wavefront OBJ (.obj) ---
fn write_terrain_obj(
land_tris: &[[[f64; 3]; 3]],
water_tris: &[[[f64; 3]; 3]],
min_x: f64,
min_y: f64,
out_path: &Path,
) -> Result<(), String> {
let file = fs::File::create(out_path).map_err(|e| format!("OBJ作成エラー: {}", e))?;
let mut w = BufWriter::new(file);
writeln!(w, "# 3D Terrain Model - Local Origin Offset: X={:.4}, Y={:.4}, Z=0.0000", min_x, min_y).map_err(|e| e.to_string())?;
let mut v_idx = 1usize;
if !land_tris.is_empty() {
writeln!(w, "\ng Terrain\no Terrain").map_err(|e| e.to_string())?;
for tri in land_tris {
for v in tri {
writeln!(w, "v {:.4} {:.4} {:.4}", v[0] - min_x, v[1] - min_y, v[2]).map_err(|e| e.to_string())?;
}
writeln!(w, "f {} {} {}", v_idx, v_idx + 1, v_idx + 2).map_err(|e| e.to_string())?;
v_idx += 3;
}
}
if !water_tris.is_empty() {
writeln!(w, "\ng Water\no Water").map_err(|e| e.to_string())?;
for tri in water_tris {
for v in tri {
writeln!(w, "v {:.4} {:.4} {:.4}", v[0] - min_x, v[1] - min_y, v[2]).map_err(|e| e.to_string())?;
}
writeln!(w, "f {} {} {}", v_idx, v_idx + 1, v_idx + 2).map_err(|e| e.to_string())?;
v_idx += 3;
}
}
w.flush().map_err(|e| e.to_string())
}
// --- 5. AutoCAD DXF (.dxf) ---
fn write_terrain_dxf(
land_tris: &[[[f64; 3]; 3]],
water_tris: &[[[f64; 3]; 3]],
min_x: f64,
min_y: f64,
out_path: &Path,
) -> Result<(), String> {
let file = fs::File::create(out_path).map_err(|e| format!("DXF作成エラー: {}", e))?;
let mut w = BufWriter::new(file);
writeln!(w, "0\nSECTION\n2\nHEADER\n9\n$INSUNITS\n70\n6\n0\nENDSEC\n0\nSECTION\n2\nENTITIES").map_err(|e| e.to_string())?;
let mut write_faces = |layer: &str, color: i32, tris: &[[[f64; 3]; 3]]| -> Result<(), String> {
for tri in tris {
let p0 = [tri[0][0] - min_x, tri[0][1] - min_y, tri[0][2]];
let p1 = [tri[1][0] - min_x, tri[1][1] - min_y, tri[1][2]];
let p2 = [tri[2][0] - min_x, tri[2][1] - min_y, tri[2][2]];
writeln!(
w,
"0\n3DFACE\n8\n{}\n62\n{}\n10\n{:.4}\n20\n{:.4}\n30\n{:.4}\n11\n{:.4}\n21\n{:.4}\n31\n{:.4}\n12\n{:.4}\n22\n{:.4}\n32\n{:.4}\n13\n{:.4}\n23\n{:.4}\n33\n{:.4}",
layer, color, p0[0], p0[1], p0[2], p1[0], p1[1], p1[2], p2[0], p2[1], p2[2], p2[0], p2[1], p2[2]
).map_err(|e| e.to_string())?;
}
Ok(())
};
if !land_tris.is_empty() {
write_faces("TERRAIN", 3, land_tris)?;
}
if !water_tris.is_empty() {
write_faces("WATER", 150, water_tris)?;
}
writeln!(w, "0\nENDSEC\n0\nEOF").map_err(|e| e.to_string())?;
w.flush().map_err(|e| e.to_string())
}
