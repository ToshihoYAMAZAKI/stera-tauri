use serde::Serialize;
use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;
use tauri::{AppHandle, Manager};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitResult {
    pub futsu_count: usize,
    pub kenrou_count: usize,
    pub muhekisha_count: usize,
    pub skipped_count: usize,
    // 生成したファイルのパスを返す
    pub futsu_path: String,
    pub kenrou_path: String,
    pub muhekisha_path: String,
}

#[tauri::command]
pub fn split_geojson(app: AppHandle, file_path: String) -> Result<SplitResult, String> {
    let file = File::open(&file_path).map_err(|e| format!("ファイルを開けません: {}", e))?;
    let mut geojson: Value = serde_json::from_reader(BufReader::new(file))
        .map_err(|e| format!("JSONパースエラー: {}", e))?;

    let features = geojson
        .get_mut("features")
        .and_then(|f| f.as_array_mut())
        .map(std::mem::take)
        .ok_or_else(|| "有効なFeatureCollectionではありません".to_string())?;

    let mut futsu = Vec::new();
    let mut kenrou = Vec::new();
    let mut muhekisha = Vec::new();
    let mut skipped_count = 0;

    for feature in features {
        let bld_type = feature
            .get("properties")
            .and_then(|p| p.get("種別"))
            .and_then(|v| v.as_str());

        match bld_type {
            Some("普通建物") => futsu.push(feature),
            Some("堅ろう建物") => kenrou.push(feature),
            Some("普通無壁舎") | Some("堅ろう無壁舎") => muhekisha.push(feature),
            _ => skipped_count += 1,
        }
    }

    // 保存先を AppData/data に統一（React側の handleCreateDataFolder と同じ場所）
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("データディレクトリの取得エラー: {}", e))?
        .join("data");
    std::fs::create_dir_all(&data_dir).map_err(|e| format!("フォルダ作成エラー: {}", e))?;

    let stem = Path::new(&file_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");

    let mut saved_paths = Vec::new();
    let outputs = [
        ("futsu", &futsu),
        ("kenrou", &kenrou),
        ("muhekisha", &muhekisha),
    ];

    for (suffix, items) in outputs {
        let mut out_json = geojson.clone();
        out_json["features"] = json!(items);

        // ファイル名は {元ファイル名}_{種別}.geojson として衝突を防ぐ
        let out_path = data_dir.join(format!("{}_{}.geojson", stem, suffix));
        let out_file = File::create(&out_path).map_err(|e| format!("ファイル作成エラー: {}", e))?;
        let mut writer = BufWriter::new(out_file);

        serde_json::to_writer(&mut writer, &out_json)
            .map_err(|e| format!("JSON書き出しエラー: {}", e))?;
        writer.flush().map_err(|e| format!("フラッシュエラー: {}", e))?;

        saved_paths.push(out_path.to_string_lossy().into_owned());
    }
    crate::log_println!("[Rust]出力先フォルダ: {:?}", data_dir);

    Ok(SplitResult {
        futsu_count: futsu.len(),
        kenrou_count: kenrou.len(),
        muhekisha_count: muhekisha.len(),
        skipped_count,
        futsu_path: saved_paths[0].clone(),
        kenrou_path: saved_paths[1].clone(),
        muhekisha_path: saved_paths[2].clone(),
    })
}
