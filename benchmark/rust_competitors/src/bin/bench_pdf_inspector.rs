use std::env;
use std::fs;
use std::process;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 {
        eprintln!("Usage: {} <input.pdf> <output.md>", args[0]);
        process::exit(2);
    }
    let res = match pdf_inspector::process_pdf(&args[1]) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("pdf-inspector error: {e}");
            process::exit(1);
        }
    };
    let md = res.markdown.unwrap_or_default();
    if let Err(e) = fs::write(&args[2], md) {
        eprintln!("write error: {e}");
        process::exit(1);
    }
}
