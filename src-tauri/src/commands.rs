// lib.rs に `mod commands;` と書き、この { } の中身を src-tauri/src/commands.rs に置くのと同じ
mod commands {
    /// lib.rs の generate_handler! から参照するので pub を付ける
    #[tauri::command]
    pub fn list_titles(max_count: u32) -> Vec<String> {
        (1..=max_count.min(3)).map(|i| format!("メモ {i}")).collect()
    }
}