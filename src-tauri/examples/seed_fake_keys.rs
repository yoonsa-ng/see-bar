//! Dev-only: seeds obviously fake keys into the real vault so the panel can be
//! checked without pasting anything. Run: cargo run --example seed_fake_keys
//! Remove them afterwards from the panel (or with --clear).
fn main() {
    #[cfg(debug_assertions)]
    see_bar_lib::dev_seed::main();
}
