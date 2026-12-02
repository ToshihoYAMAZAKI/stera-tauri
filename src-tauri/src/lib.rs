// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
// 1. 先頭にモジュール宣言を1行追加
mod geojson_splitter;
mod polygon_splitter;
mod commands;
use polygon_splitter::Quad;
use serde::Serialize;
use chrono::Local;
use std::fs;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager, Emitter};
use std::{thread, time::Duration};
use tokio::time::sleep;

#[tauri::command]
// async fn start_process(app: AppHandle) -> Result<(), String> {
async fn process_message(app: AppHandle) -> Result<(), String> {
    // 進行状況をイベントとして送信
    // 1. 読み込みメッセージ
    app.emit(
        "progress-message",
        "建物データが普通建物・堅ろう建物・無壁舎建物に分割されました．",
    )
    .map_err(|e| e.to_string())?;

    // 1秒待機
    thread::sleep(Duration::from_secs(1));

    app.emit(
        "progress-message",
        "普通建物に傾斜屋根をかける場合は四角形分割を行なって下さい．普通建物に傾斜屋根をかけない場合はファイル出力に進んでください．なお，COLLADAファイル以外で出力する場合は三角メッシュに分割して下さい。",
    )
    .map_err(|e| e.to_string())?;

    Ok(())
}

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
    polygon_splitter::split_polygon_from_file(&target_file)
}

// ステップ1: 建物データの分割処理
#[tauri::command]
async fn split_buildings(app: AppHandle) -> Result<String, String> {
    // 途中の進捗をイベントで通知
    app.emit(
        "progress-message",
        "建物データが普通建物・堅ろう建物・無壁舎建物に分割されました．",
    )
    .map_err(|e| e.to_string())?;

    // 実際の重い処理の代わり
    sleep(Duration::from_secs(1)).await;

    // 処理完了後、次に行うべき指示を戻り値として返す
    Ok("普通建物に傾斜屋根をかける場合は四角形分割を行なって下さい．普通建物に傾斜屋根をかけない場合はファイル出力に進んでください．なお，COLLADAファイル以外で出力する場合は三角メッシュに分割して下さい。".to_string())
}

// ステップ2: 四角形分割処理（次のボタン用）
#[tauri::command]
async fn divide_quads(app: AppHandle) -> Result<String, String> {
    app.emit("progress-message", "四角形分割を実行中...").map_err(|e| e.to_string())?;
    sleep(Duration::from_secs(1)).await;

    Ok("四角形分割が完了しました。ファイル出力に進んでください。".to_string())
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

// --- React (TypeScript) から呼び出すための Tauri コマンド ---
#[tauri::command]
fn cmd_log_println(message: String) -> Result<(), String> {
    write_log(&message)
}

#[tauri::command]
fn cmd_log_create_new(message: String) -> Result<(), String> {
    create_new_log(&message)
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
            process_message
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}