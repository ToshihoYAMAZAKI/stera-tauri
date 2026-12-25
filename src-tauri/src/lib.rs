// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
pub mod geojson_splitter;
mod polygon_splitter;
mod triangle_spritter;
mod mesh_exporter;
mod sloped_roof_exporter;
mod terrain_builder;
mod commands;
use polygon_splitter::Quad;
use triangle_spritter::Triangle;
use sloped_roof_exporter::LandUseRule;
// use serde::Serialize;
use chrono::Local;
use std::fs;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tauri::Manager;

#[tauri::command]
fn process_futsu_geojson(app: tauri::AppHandle) -> Result<Vec<Quad>, String> {
    // 1. AppData ディレクトリを取得
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("AppDataディレクトリの取得に失敗: {}", e))?
        .join("data");

    // 2. ディレクトリ内から「*_futsu.geojson」に一致するファイルを検索
    let entries = fs::read_dir(&app_data_dir)
        .map_err(|e| format!("AppDataフォルダを開けません ({:?}): {}", app_data_dir, e))?;

    let target_file = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|name| name.ends_with("_futsu.geojson"))
                    .unwrap_or(false)
        })
        // 更新日時（modified）が最新のものを取得
        .max_by_key(|path| {
            path.metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        })
        .ok_or_else(|| "「*_futsu.geojson」が見つかりません".to_string())?;

    // 3. 見つかったファイルのパスをサブルーチンに渡す
    let (all_quads, foreign_members) = polygon_splitter::split_polygon_from_file(&target_file)
        .map_err(|e| e.to_string())?;

    // 4. 分割後のファイルを保存する
    polygon_splitter::save_quads_as_geojson(
        &all_quads,
        foreign_members,
        &app_data_dir.join("futsu_quads.geojson"),
    )
    .map_err(|e| e.to_string())?;

    Ok(all_quads)
}

#[tauri::command]
fn process_triangle_mesh(app: tauri::AppHandle) -> Result<Vec<Triangle>, String> {
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("AppDataディレクトリの取得に失敗: {}", e))?
        .join("data");

    // 3種類の建物（普通・堅ろう・無壁舎）を一括で三角メッシュ分割し、all_triangles.geojson に保存
    triangle_spritter::process_all_buildings_to_triangles(&app_data_dir)
}

#[tauri::command]
fn export_3d_model(
    app: tauri::AppHandle,
    save_path: String,
    format: String,
    epsg: Option<String>,
    roof_type: Option<String>,
    roof_slope_ratio: Option<f64>,
    enable_land_use_color: Option<bool>,
    include_unassigned_land_use: Option<bool>,
    land_use_rules: Option<Vec<LandUseRule>>,
    include_terrain: Option<bool>,
    terrain_color: Option<String>,
) -> Result<String, String> {
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("AppDataディレクトリの取得に失敗: {}", e))?
        .join("data");

    match format.as_str() {
        "dae" | "gml" | "ifc" => {
            // 傾斜屋根ありルート（普通建物は futsu_quads.geojson、堅ろう・無壁舎は元ファイルを使用）
            let epsg_code = epsg.unwrap_or_else(|| "EPSG:6675".to_string());
            let r_type = roof_type.unwrap_or_else(|| "gable".to_string());
            let slope = roof_slope_ratio.unwrap_or(0.25);
            let use_lu_color = enable_land_use_color.unwrap_or(false);
            let include_unassigned = include_unassigned_land_use.unwrap_or(true);
            let rules = land_use_rules.unwrap_or_default();
            let use_terrain = include_terrain.unwrap_or(false);
            let t_color = terrain_color.unwrap_or_else(|| "#8c9e6e".to_string());

            sloped_roof_exporter::export_sloped_roof_3d(
                &app_data_dir,
                &save_path,
                &format,
                &epsg_code,
                &r_type,
                slope,
                use_lu_color,
                include_unassigned,
                &rules,
                use_terrain,
                &t_color,
            )
        }
        "obj" | "dxf" => {
            // 傾斜屋根なしルート（全建物を三角メッシュ化した all_triangles.geojson を使用）
            let tri_file = app_data_dir.join("all_triangles.geojson");
            if !tri_file.exists() {
                return Err(
                    "三角メッシュ分割済みのファイルが見つかりません。先に「全てを三角メッシュに分割」を実行してください。"
                        .to_string(),
                );
            }
            let use_terrain = include_terrain.unwrap_or(false);
            // OBJ / DXF の実際の3D書き出しを実行（地形統合対応）
            mesh_exporter::export_triangles_to_3d(
                &tri_file,
                &app_data_dir,
                &save_path,
                &format,
                use_terrain,
            )
        }
        _ => return Err(format!("未対応のファイル形式です: {}", format)),
    }
    // let dummy_output = format!("<!-- Exported as {} -->", format);
    // std::fs::write(&save_path, dummy_output)
    //     .map_err(|e| format!("ファイルの保存に失敗しました: {}", e))?;

    // Ok("3Dモデルの変換と保存が完了しました".to_string())
}

#[tauri::command]
fn generate_terrain_mesh(
    app_handle: tauri::AppHandle,
    input_path: String,
    grid_step_m: f64,
    clip_to_buildings: bool,
    epsg: Option<String>,
) -> Result<terrain_builder::TerrainSummary, String> {
    let app_data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("data");
    let epsg_code = epsg.unwrap_or_else(|| "EPSG:6675".to_string());
    terrain_builder::build_terrain_auto(
        &input_path,
        &app_data_dir,
        grid_step_m,
        clip_to_buildings,
        &epsg_code,
    )
}

#[tauri::command]
fn clear_working_files(app_handle: tauri::AppHandle) -> Result<(), String> {
    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| format!("AppDataディレクトリの取得に失敗しました: {}", e))?
        .join("data");

    if !data_dir.exists() {
        return Ok(());
    }

    let entries = fs::read_dir(&data_dir)
        .map_err(|e| format!("作業フォルダの読み込みに失敗しました: {}", e))?;

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");

            // .geojson ファイル、または地形メッシュデータ (terrain_grid.json) を削除
            if file_name.ends_with(".geojson") || file_name == "terrain_grid.json" {
                fs::remove_file(&path)
                    .map_err(|e| format!("ファイル削除に失敗しました ({}): {}", file_name, e))?;
            }
        }
    }

    Ok(())
}

#[derive(serde::Serialize)]
pub struct PreviewSceneData {
    pub terrain: Option<terrain_builder::TerrainGridData>,
    pub buildings_geojson: Option<String>,
}

#[tauri::command]
fn export_terrain_model(
    app_handle: tauri::AppHandle,
    save_path: String,
    format: String,
    epsg: Option<String>,
    terrain_color: Option<String>,
) -> Result<String, String> {
    let app_data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("data");
    let epsg_code = epsg.unwrap_or_else(|| "EPSG:6675".to_string());
    let color = terrain_color.unwrap_or_else(|| "#8c9e6e".to_string());

    terrain_builder::export_terrain_only_to_3d(
        &app_data_dir,
        &save_path,
        &format,
        &epsg_code,
        &color,
    )
}

fn append_geojson_features(
    path: &std::path::Path,
    building_type: &str,
    _terrain: Option<&terrain_builder::TerrainGridData>,
    features: &mut Vec<geojson::Feature>,
) {
    let Ok(content) = fs::read_to_string(path) else {
        return;
    };
    let Ok(geojson::GeoJson::FeatureCollection(collection)) =
        content.parse::<geojson::GeoJson>()
    else {
        return;
    };

    features.extend(collection.features.into_iter().map(|mut feature| {
        let properties = feature.properties.get_or_insert_with(serde_json::Map::new);
        properties
            .entry("building_type".to_string())
            .or_insert_with(|| serde_json::Value::String(building_type.to_string()));
        feature
    }));
}

fn find_latest_data_file(data_dir: &std::path::Path, suffix: &str) -> Option<PathBuf> {
    fs::read_dir(data_dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| name.ends_with(suffix))
                    .unwrap_or(false)
        })
        .max_by_key(|path| {
            path.metadata()
                .and_then(|metadata| metadata.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        })
}

#[tauri::command]
fn get_3d_preview_data(app_handle: tauri::AppHandle) -> Result<PreviewSceneData, String> {
    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("data");

    // 1. 地形グリッド読み込み
    let terrain = terrain_builder::load_terrain_grid(&data_dir)?;

    // 2. 建物データの結合（三角メッシュルートなら all_triangles.geojson、そうでなければ普通+堅ろう+無壁舎を結合）
    let mut merged_features: Vec<geojson::Feature> = Vec::new();
    let tri_path = data_dir.join("all_triangles.geojson");

    if tri_path.exists() {
        if let Ok(content) = fs::read_to_string(&tri_path) {
            if let Ok(geojson::GeoJson::FeatureCollection(fc)) = content.parse::<geojson::GeoJson>() {
                merged_features.extend(fc.features);
            }
        }
    } else {
        // 普通建物（四角形分割済みがあれば優先、無ければ分割前の *_futsu.geojson）
        let quads_path = data_dir.join("futsu_quads.geojson");
        if quads_path.exists() {
            append_geojson_features(&quads_path, "普通建物", terrain.as_ref(), &mut merged_features);
        } else if let Some(futsu_path) = find_latest_data_file(&data_dir, "_futsu.geojson") {
            append_geojson_features(&futsu_path, "普通建物", terrain.as_ref(), &mut merged_features);
        }

        // 堅ろう建物 (*_kenrou.geojson)
        if let Some(kenrou_path) = find_latest_data_file(&data_dir, "_kenrou.geojson") {
            append_geojson_features(&kenrou_path, "堅ろう建物", terrain.as_ref(), &mut merged_features);
        }

        // 無壁舎 (*_muhekisha.geojson)
        if let Some(muhekisha_path) = find_latest_data_file(&data_dir, "_muhekisha.geojson") {
            append_geojson_features(&muhekisha_path, "無壁舎", terrain.as_ref(), &mut merged_features);
        }
    }

    let buildings_geojson = if merged_features.is_empty() {
        None
    } else {
        let fc = geojson::FeatureCollection {
            bbox: None,
            features: merged_features,
            foreign_members: None,
        };
        serde_json::to_string(&geojson::GeoJson::FeatureCollection(fc)).ok()
    };

    Ok(PreviewSceneData {
        terrain,
        buildings_geojson,
    })
}

// --- React (TypeScript) から呼び出すための Tauri コマンド ---
#[tauri::command]
fn cmd_log_println(message: String) -> Result<(), String> {
    write_log(&message)
}

#[tauri::command]
fn cmd_log_create_new(message: String) -> Result<(), String> {
    create_new_log(&message)
}

// Rust内で Goの log.println 感覚で使えるマクロ（追記・新規作成）
#[macro_export]
macro_rules! log_println {
    ($($arg:tt)*) => {{
        let msg = format!($($arg)*);
        let _ = $crate::write_log(&msg);
    }};
}

// Rust内でログファイルを新規作成（上書きリセット）するマクロ
#[macro_export]
macro_rules! log_create_new {
    ($($arg:tt)*) => {{
        let msg = format!($($arg)*);
        let _ = $crate::create_new_log(&msg);
    }};
}

// React側・Rust側の両方から共通で使うグローバルロック
static LOG_MUTEX: OnceLock<Mutex<()>> = OnceLock::new();

fn get_lock() -> &'static Mutex<()> {
    LOG_MUTEX.get_or_init(|| Mutex::new(()))
}

/// macOSの .app バンドルを考慮して実行ディレクトリを取得
fn get_app_dir() -> Result<PathBuf, String> {
    let exe_path = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_dir = exe_path
        .parent()
        .ok_or_else(|| "実行ディレクトリの取得に失敗しました".to_string())?;

    // macOSの本番ビルドは "MyApp.app/Contents/MacOS" 内で動くため、3階層上の ".app" の親ディレクトリを返す
    #[cfg(target_os = "macos")]
    {
        if exe_dir.ends_with("Contents/MacOS") {
            if let Some(bundle_parent) = exe_dir
                .parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.parent())
            {
                return Ok(bundle_parent.to_path_buf());
            }
        }
    }

    Ok(exe_dir.to_path_buf())
}

fn get_log_file_path(filename: &str) -> Result<PathBuf, String> {
    Ok(get_app_dir()?.join(filename))
}

/// 共通ログ書き込み処理（書き込み専用・追記・無ければ新規作成）
pub fn write_log(message: &str) -> Result<(), String> {
    // 同時書き込みを防ぐためロックを取得（スコープを抜けると自動解除）
    let _guard = get_lock().lock().map_err(|e| e.to_string())?;
    let path = get_log_file_path("app.log")?;
    // 書き込み専用(write) + 追記(append) + 新規作成(create)
    let mut file = OpenOptions::new()
        .write(true)
        .append(true)
        .create(true)
        .open(path)
        .map_err(|e| format!("ファイルオープン失敗: {}", e))?;

    // Goの log.Println 風フォーマット: 2026/11/24 10:15:00 メッセージ
    let now = Local::now().format("%Y/%m/%d %H:%M:%S");
    writeln!(file, "{} {}", now, message)
        .map_err(|e| format!("書き込み失敗: {}", e))?;

    Ok(())
}

/// ログファイル新規作成（既存があれば空にして上書き）
pub fn create_new_log(message: &str) -> Result<(), String> {
    let _guard = get_lock().lock().map_err(|e| e.to_string())?;
    
    let path = get_log_file_path("app.log")?;
    // File::create は「書き込み専用・新規作成・既存は切り詰め(truncate)」
    let mut file = File::create(path).map_err(|e| format!("ファイル新規作成失敗: {}", e))?;

    let now = Local::now().format("%Y/%m/%d %H:%M:%S");
    writeln!(file, "{} {}", now, message).map_err(|e| format!("書き込み失敗: {}", e))?;

    Ok(())
}

// --- アプリケーションエントリーポイント ---
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Rust側からの使用例
    log_println!("[Rust] アプリケーションを起動しました");

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .invoke_handler(tauri::generate_handler![
            cmd_log_println,
            cmd_log_create_new,
            geojson_splitter::split_geojson,
            process_futsu_geojson,
            process_triangle_mesh,
            export_3d_model,
            clear_working_files,
            generate_terrain_mesh,
            get_3d_preview_data,
            export_terrain_model,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}