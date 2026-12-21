use std::env;
use std::fs;
use std::process;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 {
        eprintln!("Usage: {} <input.pdf> <output.md>", args[0]);
        process::exit(2);
    }
    let doc = match pdf_oxide::PdfDocument::open(&args[1]) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("pdf_oxide open error: {e}");
            process::exit(1);
        }
    };
    let count = match doc.page_count() {
        Ok(n) => n,
        Err(e) => {
            eprintln!("pdf_oxide page_count error: {e}");
            process::exit(1);
        }
    };
    let opts = Default::default();
    let mut parts = Vec::with_capacity(count);
    for page in 0..count {
        match doc.to_markdown(page, &opts) {
            Ok(md) => parts.push(md),
            Err(e) => {
                eprintln!("pdf_oxide page {page} error: {e}");
            }
        }
    }
    if let Err(e) = fs::write(&args[2], parts.join("\n\n")) {
        eprintln!("write error: {e}");
        process::exit(1);
    }
}
