// The Windows GUI subsystem keeps Luma from opening a terminal window. A console-subsystem binary
// gets a terminal allocated by Windows, and closing that terminal terminates the resident process.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

fn main() {
    if let Err(error) = luma_launcher::main_entry() {
        luma_launcher::console::err(&format!("luma: {error}"));
        std::process::exit(1);
    }
}
