mod compiler;
mod interpreter;
mod lexer;
mod parser;

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use interpreter::Interpreter;
use lexer::tokenize;
use parser::parse_block;

const VERSION: &str = "0.7.0";

fn print_version() {
    println!("EZE Programming Language v{} (Linux Mint / Native Rust Edition)", VERSION);
    println!("Philosophy : Natural-English, Symbol-Free Coding Language");
    println!("Architecture: Native Rust Interpreter + REPL + C/Windows Compiler");
    println!("");
    println!("Core Capabilities:");
    println!("  - Simple English sentences ending with '.' (optional \"...\" quotes)");
    println!("  - BODMAS math, decimals ('point'), grouping ('group ... ungroup')");
    println!("  - Functions, Modules ('Use'), Lists, Nested Objects & Dynamic Keys");
    println!("  - Typed Error Handling ('Try / On file|math|net error / End try.')");
    println!("  - Built-in HTTP Web Server, Internet Client ('Fetch'), Two-way JSON");
    println!("  - 2D GUI Windows, Game Canvas ('Draw hero/star/bomb') & Zenity Popups");
    println!("  - Mark-and-Sweep Garbage Collector in compiled native binaries");
}

fn print_help() {
    println!("EZE Programming Language v{}", VERSION);
    println!("");
    println!("USAGE:");
    println!("  eze                       Start interactive multi-line REPL");
    println!("  eze <file.eze>            Run an EZE program");
    println!("  eze run <file.eze>        Run an EZE program");
    println!("  eze build <file> [out]    Compile to standalone Linux executable");
    println!("  eze build-win <file> [out] Cross-compile to standalone Windows .exe");
    println!("  eze --version             Show version and language info");
    println!("  eze --help                Show this help guide");
    println!("");
    println!("QUICK EXAMPLE:");
    println!("  Say \"Hello from EZE!\".");
    println!("  Set score to 10 plus 5 times 2.");
    println!("  If score is greater than 15 then.");
    println!("      Show score.");
    println!("  End if.");
}

fn run_source(code: &str, interp: &mut Interpreter) -> Result<(), String> {
    let sentences = tokenize(code)?;
    let (ast, _) = parse_block(&sentences, 0, &[])?;
    interp.exec_block(&ast)?;
    Ok(())
}

fn run_file(filename: &str) {
    let path = Path::new(filename);
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let base_dir = abs.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
    let mut interp = Interpreter::new(base_dir);

    match fs::read_to_string(path) {
        Ok(code) => {
            if let Err(err) = run_source(&code, &mut interp) {
                eprintln!("{}", err);
                std::process::exit(1);
            }
        }
        Err(_) => {
            eprintln!("File '{}' not found.", filename);
            std::process::exit(1);
        }
    }
}

fn block_depth(code: &str) -> i32 {
    let Ok(sentences) = tokenize(code) else {
        return 0;
    };
    let mut depth = 0;
    for s in sentences {
        let first = s.tokens[0].value.to_lowercase();
        if !s.tokens[0].is_quoted
            && matches!(first.as_str(), "if" | "repeat" | "for" | "while" | "define" | "try")
        {
            depth += 1;
        } else if !s.tokens[0].is_quoted && first == "end" {
            depth -= 1;
        }
    }
    depth
}

fn start_repl() {
    println!("EZE Language v{} Native (Rust Edition) — Type 'Exit.' to quit", VERSION);
    let base_dir = env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf());
    let mut interp = Interpreter::new(base_dir);
    let mut buffer: Vec<String> = Vec::new();

    loop {
        let prompt = if buffer.is_empty() { "eze> " } else { "... " };
        print!("{}", prompt);
        io::stdout().flush().ok();

        let mut line = String::new();
        match io::stdin().read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                eprintln!("Input error: {}", e);
                break;
            }
        }

        let trimmed = line.trim();
        if buffer.is_empty() && trimmed.eq_ignore_ascii_case("exit.") {
            break;
        }
        if trimmed.is_empty() {
            continue;
        }

        buffer.push(line);
        let code = buffer.join("");
        if !code.trim_end().ends_with('.') {
            continue;
        }
        if block_depth(&code) > 0 {
            continue;
        }

        if let Err(err) = run_source(&code, &mut interp) {
            eprintln!("{}", err);
        }
        buffer.clear();
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() == 1 {
        start_repl();
    } else if matches!(args[1].as_str(), "--version" | "-v" | "version") {
        print_version();
    } else if matches!(args[1].as_str(), "--help" | "-h" | "help") {
        print_help();
    } else if args[1] == "build" || args[1] == "build-win" {
        let windows = args[1] == "build-win";
        if args.len() < 3 {
            eprintln!("Usage: eze {} <file.eze> [output_name]", args[1]);
            std::process::exit(1);
        }
        let in_path = Path::new(&args[2]);
        let stem = in_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("eze_out");
        let default_out = if windows {
            format!("{}.exe", stem)
        } else {
            stem.to_string()
        };
        let out_name = if args.len() >= 4 {
            args[3].clone()
        } else {
            default_out
        };
        let out_path = Path::new(&out_name);
        match compiler::compile_file(in_path, out_path, windows) {
            Ok(()) => println!("Compiled successfully -> ./{}", out_name),
            Err(err) => {
                eprintln!("{}", err);
                std::process::exit(1);
            }
        }
    } else if args[1] == "run" {
        if args.len() < 3 {
            eprintln!("Usage: eze run <file.eze>");
            std::process::exit(1);
        }
        run_file(&args[2]);
    } else {
        run_file(&args[1]);
    }
}
