// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Called by See Bar's Claude Code plugin: print a line,
    // report the plan figures to the running panel, exit. No window, no vault.
    if std::env::args().nth(1).as_deref() == Some("--statusline") {
        see_bar_lib::claude_plan::statusline_main();
        return;
    }
    #[cfg(debug_assertions)]
    if std::env::args().nth(1).as_deref() == Some("--seed-fake-keys") {
        return see_bar_lib::dev_seed::main();
    }
    see_bar_lib::run()
}
