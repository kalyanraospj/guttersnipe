use std::env;
use std::fs;
use std::process;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 {
        eprintln!("Usage: {} <input.pdf> <output.txt>", args[0]);
        process::exit(2);
    }
    let doc = match lopdf::Document::load(&args[1]) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("lopdf load error: {e}");
            process::exit(1);
        }
    };
    let mut pages: Vec<u32> = doc.get_pages().keys().copied().collect();
    pages.sort_unstable();
    let text = match doc.extract_text(&pages) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("lopdf extract_text error: {e}");
            process::exit(1);
        }
    };
    if let Err(e) = fs::write(&args[2], text) {
        eprintln!("write error: {e}");
        process::exit(1);
    }
}
