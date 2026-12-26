mod scan;
mod treemap;
mod ui;

use std::path::PathBuf;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    match first.as_ref().and_then(|a| a.to_str()) {
        Some("-h" | "--help") => println!("usage: deepsearch [folder]\n       deepsearch --scan <folder>   print the totals without a window"),
        Some("--scan") => {
            let folder = args.next().map_or_else(|| ".".into(), PathBuf::from);
            match scan::scan(&folder, &scan::Progress::new()) {
                Ok(Some(tree)) => println!(
                    "{} bytes in {} files, {} folders unreadable, {:.2?}",
                    tree.nodes[0].size, tree.nodes[0].files, tree.unreadable.len(), tree.took
                ),
                Ok(None) => {}
                Err(e) => fail(&format!("{}: {e}", folder.display())),
            }
        }
        _ => {
            if let Err(e) = ui::run(first.map(PathBuf::from)) {
                fail(&e.to_string());
            }
        }
    }
}

fn fail(message: &str) -> ! {
    eprintln!("deepsearch: {message}");
    std::process::exit(1);
}
