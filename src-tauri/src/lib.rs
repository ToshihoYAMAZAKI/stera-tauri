// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
pub mod geojson_splitter;
mod polygon_splitter;
mod commands;
use polygon_splitter::Quad;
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

// 三角形を表す構造体（フロントエンドに件数や頂点を返す場合）
#[derive(serde::Serialize)]
pub struct Triangle {
    pub vertices: [[f64; 2]; 3],
}

#[tauri::command]
fn process_triangle_mesh(app: tauri::AppHandle) -> Result<Vec<Triangle>, String> {
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("AppDataディレクトリの取得に失敗: {}", e))?
        .join("data");

    // 1. 四角形分割済みのファイル（futsu_quads.geojson）があればそれを優先し、
    //    なければ元の普通建物ファイル（*_futsu.geojson）を対象にする等の分岐処理を記述
    let quads_file = app_data_dir.join("futsu_quads.geojson");
    if !quads_file.exists() {
        // TODO: 四角形を2つの三角形に分割する処理
    } else {
        // TODO: 元のポリゴンを三角メッシュ分割（earcutr クレート等）する処理
    }

    // 仮の戻り値（分割後の三角形リストを返す）
    let triangles: Vec<Triangle> = Vec::new(); // TODO: 実際の三角形データを返す

    // 2. 分割後のファイルを保存（例: futsu_triangles.geojson）
    // save_triangles_as_geojson(&triangles, &app_data_dir.join("futsu_triangles.geojson"))?;

    Ok(triangles)
}

#[tauri::command]
fn export_3d_model(app: tauri::AppHandle, save_path: String, format: String) -> Result<(), String> {
    // 3Dモデルのエクスポート処理をここに実装
    // 例: format に応じて glTF, OBJ, STL などの形式で保存する
    // save_3d_model(&app, &save_path, &format)?;
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("AppDataディレクトリの取得に失敗: {}", e))?
        .join("data");

    // ここで実際の3Dモデルデータを生成し、指定された save_path に保存する処理を実装
    // 1. 形式に応じたバリデーション・入力ファイルの確認
    match format.as_str() {
        "dae" => {
            // COLLADA (.dae) の変換処理
            // TODO: app_data_dir 内のデータを読み込み、COLLADA XML を生成
        } | "obj" | "stl" => {
            // OBJ / STL は三角メッシュ分割が必要
            let tri_file = app_data_dir.join("futsu_triangles.geojson");
            if !tri_file.exists() {
                return Err("三角メッシュ分割済みのファイルが見つかりません。先に三角メッシュ分割を実行してください。".to_string());
            }
            // TODO: tri_file 等を読み込み、OBJ または STL 形式で生成
        } | _ => return Err(format!("未対応のファイル形式です: {}", format)),
    }

    // 2. 保存処理（save_path に書き込み）
    // 2. 指定された save_path へファイルを書き出し（以下はダミー出力の例）
    let dummy_output = format!("<!-- Exported as {} -->", format);
    std::fs::write(&save_path, dummy_output).map_err(|e| format!("ファイルの保存に失敗しました: {}", e))?;

    Ok(())
    // Ok("3Dモデルの変換と保存が完了しました".to_string())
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}