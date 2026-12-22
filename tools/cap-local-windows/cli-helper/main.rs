mod selftest;
use clap::{Parser, Subcommand};
use std::io::{Write, stdout};
#[derive(Parser)]
#[command(name = "Cap Local A/V", version = "0.7.1")]
struct Cli {
    #[command(subcommand)]
    command: Command,
    #[arg(long, global = true)]
    json: bool,
}
#[derive(Subcommand)]
enum Command {
    Selftest(selftest::SelftestArgs),
}
pub fn write_json_line<T: serde::Serialize>(value: &T) -> Result<(), String> {
    let mut stdout = stdout().lock();
    serde_json::to_writer(&mut stdout, value).map_err(|e| e.to_string())?;
    writeln!(stdout).map_err(|e| e.to_string())?;
    stdout.flush().map_err(|e| e.to_string())
}
pub fn write_json<T: serde::Serialize>(value: &T) -> Result<(), String> {
    write_json_line(value)
}
mod export {
    use cap_export::{
        ExporterBase,
        mp4::{ExportCompression, Mp4ExportSettings},
    };
    use cap_project::{ProjectConfiguration, RecordingMeta, XY};
    use std::{
        path::PathBuf,
        sync::{Arc, atomic::AtomicBool},
    };
    pub async fn export_project_default(path: PathBuf) -> Result<PathBuf, String> {
        cap_recording::recovery::RecoveryManager::remux_if_needed(&path)
            .map_err(|e| e.to_string())?;
        let meta = RecordingMeta::load_for_project(&path).map_err(|e| e.to_string())?;
        let config = ProjectConfiguration::load(&path).unwrap_or_else(|_| meta.project_config());
        let output = path.join("av-test-render.mp4");
        let base = ExporterBase::builder(path)
            .with_output_path(output)
            .with_config(config)
            .build_for_mp4(Arc::new(AtomicBool::new(false)))
            .await
            .map_err(|e| e.to_string())?;
        Mp4ExportSettings {
            fps: 60,
            resolution_base: XY::new(1920, 1080),
            compression: ExportCompression::Maximum,
            custom_bpp: None,
            force_ffmpeg_decoder: false,
            optimize_filesize: false,
        }
        .export_prepared(base, |_| true)
        .await
        .map_err(|e| e.to_string())
    }
}
fn main() {
    cap_enc_ffmpeg::isolated_self_test::run_child_or_register_host();
    let cli = Cli::parse();
    let Command::Selftest(args) = cli.command;
    let rx = selftest::pattern::install_main_thread_runner();
    let worker = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            struct Shutdown;
            impl Drop for Shutdown {
                fn drop(&mut self) {
                    selftest::pattern::shutdown_main_thread_runner();
                }
            }
            let _guard = Shutdown;
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_stack_size(16 * 1024 * 1024)
                .build()
                .unwrap();
            let result = rt.block_on(args.run(cli.json));
            if result.is_ok() {
                std::io::stdout().flush().ok();
                std::process::exit(0);
            }
            result
        })
        .unwrap();
    selftest::pattern::serve_main_thread(rx);
    if let Err(msg) = worker.join().unwrap() {
        eprintln!("{msg}");
        std::process::exit(1);
    }
}
