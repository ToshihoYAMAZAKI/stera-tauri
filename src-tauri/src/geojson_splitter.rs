use serde::Serialize;
use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitResult {
    pub futsu_count: usize,
    pub kenrou_count: usize,
    pub muhekisha_count: usize,
    pub skipped_count: usize,
}

// 外部（lib.rs）から呼び出せるように `pub` を付ける
#[tauri::command]
pub async fn split_geojson(file_path: String) -> Result<SplitResult, String> {
    let file = File::open(&file_path).map_err(|e| format!("ファイルを開けません: {}", e))?;
    let reader = BufReader::new(file);
    let mut geojson: Value = serde_json::from_reader(reader).map_err(|e| format!("JSONパースエラー: {}", e))?;

    let features = geojson.get_mut("features").and_then(|f| f.as_array_mut()).map(std::mem::take).ok_or_else(|| "有効なFeatureCollectionではありません".to_string())?;

    let mut futsu = Vec::new();
    let mut kenrou = Vec::new();
    let mut muhekisha = Vec::new();
    let mut skipped_count = 0;

    for feature in features {
        let bld_type = feature.get("properties").and_then(|p| p.get("種別")).and_then(|v| v.as_str());

        match bld_type {
            Some("普通建物") => futsu.push(feature),
            Some("堅ろう建物") => kenrou.push(feature),
            Some("普通無壁舎") | Some("堅ろう無壁舎") => muhekisha.push(feature),
            _ => skipped_count += 1,
        }
    }

    let result = SplitResult {
        futsu_count: futsu.len(),
        kenrou_count: kenrou.len(),
        muhekisha_count: muhekisha.len(),
        skipped_count,
    };

    let path = Path::new(&file_path);
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("output");

    let outputs = [
        ("futsu", futsu),
        ("kenrou", kenrou),
        ("muhekisha", muhekisha)
    ];

    for (suffix, items) in outputs {
        let mut out_json = geojson.clone();
        out_json["features"] = json!(items);

        let out_path = parent.join(format!("{}_{}.geojson", stem, suffix));
        let out_file = File::create(&out_path).map_err(|e| format!("ファイル作成エラー: {}", e))?;
        let writer = BufWriter::new(out_file);

        serde_json::to_writer(writer, &out_json).map_err(|e| format!("JSON書き出しエラー: {}", e))?;
    }

    Ok(result)
}