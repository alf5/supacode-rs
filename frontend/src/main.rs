//! Supacode Leptos (CSR) frontend entry point.

mod app;
mod detail;
mod icons;
mod model;
mod palette;
mod settings;
mod sidebar;
mod tauri;
mod term;

use app::App;

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}
