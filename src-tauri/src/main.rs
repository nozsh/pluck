// на Windows в release-сборке скрывает дополнительное консольное окно, строку не удалять
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// точка входа бинарника: вся инициализация Tauri и IPC-команды находятся в app_lib (lib.rs)
fn main() {
  app_lib::run();
}
