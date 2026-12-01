#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod gui_win;
mod server;

use std::sync::Arc;

struct CliOptions {
    cli_mode: bool,
    host: String,
    port: u16,
    autostart: bool,
}

fn parse_args() -> CliOptions {
    let mut opts = CliOptions {
        cli_mode: !cfg!(windows),
        host: "127.0.0.1".to_string(),
        port: 3000,
        autostart: true,
    };

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--cli" | "--headless" => opts.cli_mode = true,
            "--no-autostart" => opts.autostart = false,
            "-p" | "--port" => {
                if let Some(val) = args.get(i + 1) {
                    if let Ok(p) = val.parse::<u16>() {
                        opts.port = p;
                    }
                    i += 1;
                }
            }
            "-H" | "--host" => {
                if let Some(val) = args.get(i + 1) {
                    opts.host = val.clone();
                    i += 1;
                }
            }
            "-h" | "--help" => {
                attach_parent_console();
                println!(
                    "Manga Splitter — Local Server (Windows & Android Termux)\n\n\
                     PENGGUNAAN:\n  \
                       manga-splitter [opsi]\n\n\
                     OPSI:\n  \
                       --cli              Jalankan di terminal tanpa jendela GUI Runner (otomatis di Android/Linux)\n  \
                       -H, --host <IP>    Host bind (default: 127.0.0.1)\n  \
                       -p, --port <PORT>  Port HTTP (default: 3000)"
                );
                std::process::exit(0);
            }
            _ => {}
        }
        i += 1;
    }

    opts
}

fn attach_parent_console() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() {
    let opts = parse_args();

    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Gagal menginisialisasi Tokio runtime"),
    );

    if opts.cli_mode {
        attach_parent_console();
        rt.block_on(async move {
            match server::start_http_server(&opts.host, opts.port, None).await {
                Ok(mut srv) => {
                    let browse_host = if opts.host == "0.0.0.0" {
                        "127.0.0.1"
                    } else {
                        &opts.host
                    };
                    let url = format!("http://{browse_host}:{}", srv.addr.port());
                    println!("============================================");
                    println!("  Manga Splitter aktif di:");
                    println!("  {url}");
                    println!("  Buka alamat di atas secara manual di browser.");
                    println!("  Tekan Ctrl+C untuk menghentikan server.");
                    println!("============================================");

                    let _ = tokio::signal::ctrl_c().await;
                    println!("\nMenghentikan server...");
                    srv.stop();
                }
                Err(e) => {
                    eprintln!("[!] {e}");
                    std::process::exit(1);
                }
            }
        });
        return;
    }

    #[cfg(windows)]
    if let Err(e) = gui_win::run_gui_runner(rt, opts.host, opts.port, opts.autostart) {
        attach_parent_console();
        eprintln!("[!] Error GUI: {e}");
        std::process::exit(1);
    }
}
