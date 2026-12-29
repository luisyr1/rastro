mod demo;

#[cfg(feature = "gui")]
mod gui;

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_help();
        return ExitCode::SUCCESS;
    }
    if args.first().map(String::as_str) == Some("scan") {
        return match args.get(1) {
            Some(path) => scan_to_stdout(path),
            None => {
                eprintln!("uso: rastro scan <carpeta-o-imagen>");
                ExitCode::from(2)
            }
        };
    }

    #[cfg(feature = "gui")]
    {
        let demo = args.iter().any(|arg| arg == "--demo");
        let initial = if demo {
            Some(demo::make_demo_dir())
        } else {
            args.into_iter()
                .find(|arg| !arg.starts_with('-'))
                .map(PathBuf::from)
        };
        return match gui::run(initial, demo) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("{err}");
                ExitCode::FAILURE
            }
        };
    }

    #[cfg(not(feature = "gui"))]
    {
        eprintln!("este binario se compiló sin la ventana; usa `rastro scan <ruta>`");
        let _ = args;
        ExitCode::FAILURE
    }
}

fn scan_to_stdout(path: &str) -> ExitCode {
    match rastro::scan_collect(std::path::Path::new(path)) {
        Ok(hits) => match rastro::hits_json(&hits) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("{err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!(
        "\
Rastro recupera archivos sin escribir en el origen.

  rastro                     abre la ventana
  rastro <ruta>              analiza esa carpeta o imagen
  rastro --demo              abre la ventana con archivos de ejemplo
  rastro scan <ruta>         lista lo encontrado, en JSON

Atajos: Ctrl+O abre una carpeta, Ctrl+R recupera, espacio marca,
flechas mueven la selección. Lo copiado sale siempre a otra carpeta."
    );
}
