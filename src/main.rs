use clap::{Parser, Subcommand};
use nungeum::api;
use nungeum::error::{NgError, Result, io_err};
use serde_json::{Map, Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Scientific graphs and curve fitting for AI agents: JSON in, JSON and figures out.
///
/// REQUEST is a JSON file, inline JSON (starting with '{') or '-' for stdin.
/// Relative paths inside a request file are taken from that file's folder.
/// Exit status: 0 done, 1 failed, 2 bad request (details as JSON on stdout).
#[derive(Parser)]
#[command(name = "nungeum", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    /// Print JSON on one line.
    #[arg(long, global = true)]
    compact: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Describe a data file: columns, units, ranges, first rows.
    Inspect {
        file: String,
        #[arg(long)]
        preview: Option<usize>,
        /// Sheet of a spreadsheet, by name or number.
        #[arg(long)]
        sheet: Option<String>,
        /// Cells of a spreadsheet, such as A9:M282.
        #[arg(long)]
        range: Option<String>,
    },
    /// Draw a figure.
    Plot {
        request: String,
        /// Output file(s), overriding `output` (.png, .svg, .pdf).
        #[arg(short, long)]
        output: Vec<String>,
    },
    /// Fit a model to data.
    Fit { request: String },
    /// Find peaks.
    Peaks { request: String },
    /// Areas under a curve.
    Integrate { request: String },
    /// Read numbers off a curve: y at an x, x where y reaches a value.
    Values { request: String },
    /// Apply data steps and save or describe the result.
    Transform { request: String },
    /// List the fit models, or the parameters of one.
    Models { model: Option<String> },
    /// JSON Schema of a request (plot, fit, …).
    Schema { command: String },
    /// Print the guide with worked examples.
    Guide,
    /// Run as an MCP server on stdin/stdout.
    Mcp,
}

fn request(s: &str) -> Result<(Value, Option<PathBuf>)> {
    let (src, base) = if s == "-" {
        let mut b = String::new();
        std::io::stdin().read_to_string(&mut b).map_err(|e| io_err("stdin", e))?;
        (b, None)
    } else if s.trim_start().starts_with('{') {
        (s.to_string(), None)
    } else {
        let p = Path::new(s);
        (std::fs::read_to_string(p).map_err(|e| io_err(s, e))?, p.parent().filter(|d| !d.as_os_str().is_empty()).map(|d| d.to_path_buf()))
    };
    let v = serde_json::from_str(&src).map_err(|e| NgError::new("spec", format!("the request is not valid JSON: {e}")))?;
    Ok((v, base))
}

fn run(cmd: Cmd) -> Result<Value> {
    let go = |tool: &str, r: &str| -> Result<Value> {
        let (v, base) = request(r)?;
        Ok(api::call(tool, v, base.as_deref(), false)?.json)
    };
    match cmd {
        Cmd::Inspect { file, preview, sheet, range } => {
            let mut m = Map::new();
            let mut data = json!({"file": file});
            if let Some(s) = sheet {
                data["sheet"] = s.parse::<usize>().map(|n| json!(n)).unwrap_or(json!(s));
            }
            if let Some(r) = range {
                data["range"] = json!(r);
            }
            m.insert("data".into(), data);
            if let Some(p) = preview {
                m.insert("preview".into(), json!(p));
            }
            Ok(api::call("inspect", Value::Object(m), None, false)?.json)
        }
        Cmd::Plot { request: r, output } => {
            let (mut v, base) = request(&r)?;
            if !output.is_empty() {
                // Paths typed on the command line are relative to where it was typed.
                let cwd = std::env::current_dir().map_err(|e| io_err(".", e))?;
                v["output"] = json!(output.iter().map(|o| cwd.join(o).display().to_string()).collect::<Vec<_>>());
            }
            if v.get("output").is_none() {
                return Err(NgError::new("usage", "no output file").hint("add -o figure.png, or \"output\" in the request"));
            }
            Ok(api::call("plot", v, base.as_deref(), false)?.json)
        }
        Cmd::Fit { request } => go("fit", &request),
        Cmd::Peaks { request } => go("peaks", &request),
        Cmd::Integrate { request } => go("integrate", &request),
        Cmd::Values { request } => go("values", &request),
        Cmd::Transform { request } => go("transform", &request),
        Cmd::Models { model } => Ok(api::call("models", json!({"model": model}), None, false)?.json),
        Cmd::Schema { command } => api::TOOLS
            .iter()
            .find(|t| t.name == command)
            .map(|t| (t.schema)())
            .ok_or_else(|| NgError::new("usage", format!("no command '{command}'")).hint(api::TOOLS.iter().map(|t| t.name).collect::<Vec<_>>().join(", "))),
        Cmd::Guide | Cmd::Mcp => unreachable!(),
    }
}

fn main() {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Guide => print!("{}", api::GUIDE),
        Cmd::Mcp => {
            if nungeum::mcp::serve().is_err() {
                std::process::exit(1);
            }
        }
        cmd => {
            let (v, code) = match run(cmd) {
                Ok(v) => (v, 0),
                Err(e) => (json!({"error": e}), e.exit_code()),
            };
            println!("{}", if cli.compact { v.to_string() } else { serde_json::to_string_pretty(&v).unwrap() });
            std::process::exit(code);
        }
    }
}
