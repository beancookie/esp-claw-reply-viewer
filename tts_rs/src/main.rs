//! ESP-Claw LAN TTS service entry point.
//!
//! Release builds are a Windows GUI subsystem binary: no console window on
//! launch, a native tray icon provides access to the admin page, and
//! startup failures are shown in a message box. `--console` attaches to a
//! parent console for debugging. All synthesis uses Edge TTS and WAV conversion
//! is pure Rust (no Python, no ffmpeg).

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Context;

use esp_claw_tts::config;
use esp_claw_tts::state::AppState;
use esp_claw_tts::store::Store;
use esp_claw_tts::{browser, http, instance, logging, tray};

#[derive(Debug, Default)]
struct Args {
    console: bool,
    no_open: bool,
    restart: bool,
    port: Option<u16>,
    data_dir: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--console" => args.console = true,
            "--no-open" => args.no_open = true,
            "--restart" => args.restart = true,
            "--port" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--port 需要一个端口号".to_string())?;
                let port: u16 = value
                    .parse()
                    .map_err(|_| format!("无效的端口号：{value}"))?;
                if port == 0 {
                    return Err("端口号必须在 1..65535 之间".to_string());
                }
                args.port = Some(port);
            }
            "--data-dir" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--data-dir 需要一个目录路径".to_string())?;
                if value.trim().is_empty() {
                    return Err("--data-dir 不能为空".to_string());
                }
                args.data_dir = Some(PathBuf::from(value));
            }
            "--help" | "-h" => {
                return Err(
                    "用法：esp-claw-tts [--console] [--no-open] [--port 5000] [--data-dir <目录>] [--restart]"
                        .to_string(),
                );
            }
            other => return Err(format!("未知参数：{other}")),
        }
    }
    Ok(args)
}

/// Legacy `EDGE_PROXY` compatibility: map it onto the standard proxy variables
/// reqwest reads before the Edge client is constructed.
fn apply_edge_proxy_env() {
    if let Some(proxy) = config::edge_proxy_from_env() {
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            // SAFETY: called once at startup before any worker threads are
            // spawned or read the environment.
            unsafe {
                std::env::set_var(key, &proxy);
            }
        }
    }
}

fn main() {
    if logging::console_mode() {
        logging::attach_console();
    }

    let args = match parse_args() {
        Ok(args) => args,
        Err(error) => {
            logging::startup_error("ESP-Claw TTS", &format!("参数错误：{error}"));
            std::process::exit(2);
        }
    };

    if !instance::acquire(args.restart) {
        if args.restart {
            logging::startup_error("ESP-Claw TTS", "重启失败：旧实例未在 15 秒内退出");
            std::process::exit(1);
        }
        // The existing instance was asked to open its admin page.
        return;
    }

    // Must run before the Tokio runtime (and its worker threads) exists.
    apply_edge_proxy_env();

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            logging::startup_error(
                "ESP-Claw TTS 启动失败",
                &format!("创建异步运行时失败：{error}"),
            );
            std::process::exit(1);
        }
    };

    if let Err(error) = runtime.block_on(run(args)) {
        let message = format!("{error:#}");
        logging::startup_error("ESP-Claw TTS 启动失败", &message);
        std::process::exit(1);
    }
}

async fn run(args: Args) -> anyhow::Result<()> {
    let console = logging::console_mode();
    let data_dir = args
        .data_dir
        .clone()
        .unwrap_or_else(config::default_data_dir);
    std::fs::create_dir_all(&data_dir)
        .with_context(|| format!("创建数据目录失败：{}", data_dir.display()))?;
    let log_dir = config::log_dir(&data_dir);
    logging::init(log_dir, console);
    logging::log(
        "INFO",
        &format!(
            "ESP-Claw TTS {} 启动中，数据目录 {}，监听端口 {}",
            config::VERSION,
            data_dir.display(),
            args.port.unwrap_or(config::DEFAULT_PORT)
        ),
    );

    if config::edge_proxy_from_env().is_some() {
        logging::log("INFO", "已启用 EDGE_PROXY 代理设置");
    }

    let store = Store::open(&config::db_path(&data_dir));
    if store.degraded() {
        logging::log(
            "WARN",
            "数据库不可用，本次使用内存存储（设置与最近请求不会保留）",
        );
    }

    let port = args.port.unwrap_or(config::DEFAULT_PORT);
    let state = AppState::new(data_dir.clone(), port, store).context("初始化 TTS 服务状态失败")?;

    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("绑定端口失败：{addr}（端口可能已被占用）"))?;

    let url = format!("http://127.0.0.1:{port}");
    let tray_thread = tray::spawn(
        url.clone(),
        data_dir.clone(),
        port,
        tray::find_icon(),
        state.quit.clone(),
    );

    logging::log(
        "INFO",
        &format!(
            "HTTP 服务已启动：监听 0.0.0.0:{port}，管理页 {url}，默认音色 {}",
            state.settings().default_voice
        ),
    );
    if console {
        println!("ESP-Claw TTS 已启动：{url}");
        println!("设备调用地址：http://<本机局域网 IP>:{port}/v1/audio/speech（健康检查 /health）");
        println!("按 Ctrl+C 或通过托盘/管理页退出。");
    }
    if !args.no_open {
        browser::open(&url);
    }

    let app = http::router(state.clone());
    let serve = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    );
    let quit = state.quit.clone();
    let result = tokio::select! {
        result = serve => {
            logging::log("INFO", "HTTP 服务结束");
            Some(result)
        }
        _ = tokio::signal::ctrl_c() => {
            logging::log("INFO", "收到 Ctrl+C");
            None
        }
        _ = quit.notified() => {
            logging::log("INFO", "收到退出请求");
            None
        }
    };

    tray::stop();
    drop(tray_thread);
    logging::log("INFO", "已退出");

    if let Some(result) = result {
        result.context("HTTP 服务异常退出")?;
    }
    Ok(())
}
