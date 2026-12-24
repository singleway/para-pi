//! Native GPUI workbench for ParaPi.
//!
//! Everything renderer-independent comes from `work-viewmodel`; this binary only
//! provides windowing, layout and input.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod agent;
mod background;
mod crash_report;
mod data;
mod file_lock;
#[path = "rpi_hosts/control.rs"]
mod host_mode;
mod icons;
#[cfg(target_os = "linux")]
mod linux_tray;
#[cfg(target_os = "macos")]
mod macos;
mod notifications;
mod prompt;
mod shell;
mod theme;
mod updates;
#[cfg(target_os = "windows")]
mod windows_instance;
#[cfg(target_os = "windows")]
mod windows_tray;

use gpui::{
    App, AppContext as _, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point,
    px, size,
};
use shell::{Shell, workbench::Workbench};

const PRODUCT_NAME: &str = "ParaPi";

#[cfg(unix)]
const DESKTOP_NOFILE_SOFT_LIMIT: libc::rlim_t = 4096;

#[cfg(unix)]
fn raise_file_descriptor_limit() {
    let mut limits = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // Best effort only. The host remains usable when the platform refuses the
    // requested soft limit or provides a lower hard limit.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) } != 0 {
        return;
    }
    let target = if limits.rlim_max == libc::RLIM_INFINITY {
        DESKTOP_NOFILE_SOFT_LIMIT
    } else {
        DESKTOP_NOFILE_SOFT_LIMIT.min(limits.rlim_max)
    };
    if limits.rlim_cur >= target {
        return;
    }
    let updated = libc::rlimit {
        rlim_cur: target,
        rlim_max: limits.rlim_max,
    };
    let _ = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &updated) };
}

struct PluginWorkers(work_host::plugins::background::Supervisor);
impl gpui::Global for PluginWorkers {}

fn main() {
    #[cfg(unix)]
    raise_file_descriptor_limit();
    crash_report::install();
    #[cfg(target_os = "windows")]
    if std::env::var_os("GPUI_DISABLE_DIRECT_COMPOSITION").is_none() {
        // GPUI 0.2's topmost DirectComposition target covers native inspector
        // child windows. Its HWND swap chain supports these WebView2 controls.
        // SAFETY: This is the entry point, before starting any other threads.
        unsafe { std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "1") };
    }
    let first = std::env::args_os().nth(1);
    if first.as_deref()
        == Some(std::ffi::OsStr::new(
            work_host::plugins::background::WORKER_FLAG,
        ))
    {
        if !work_host::plugins::background::run_worker() {
            std::process::exit(1);
        }
        return;
    }
    #[cfg(unix)]
    if first.as_deref() == Some(std::ffi::OsStr::new(host_mode::SUPERVISOR)) {
        if let Err(error) = host_mode::supervise(std::env::args_os().skip(2)) {
            work_host::report_error(&format!("[rpi-work-host] {error}"));
            std::process::exit(1);
        }
        return;
    }
    let service = first.as_deref() == Some(std::ffi::OsStr::new(work_host::SERVICE_FLAG));
    if service || first.as_deref() == Some(std::ffi::OsStr::new(work_host::LOCAL_SERVICE_FLAG)) {
        // The node shuts down synchronously on this thread. Keep the Unix
        // Host connections running on a shared worker until shutdown drains them.
        #[cfg(unix)]
        let mut runtime = {
            let mut builder = tokio::runtime::Builder::new_multi_thread();
            builder.worker_threads(1).thread_name("work-rpi-host");
            builder
        };
        #[cfg(not(unix))]
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        let result = runtime
            .enable_all()
            .build()
            .map_err(|error| error.to_string())
            .and_then(|runtime| runtime.block_on(agent::run_node_service(service)));
        if let Err(error) = result {
            work_host::report_error(&format!("[para-pi-node] {error}"));
            std::process::exit(1);
        }
        return;
    }
    if let Some(extension) = std::env::var_os(work_host::DESKTOP_AGENT_LIBRARY_ENV) {
        match agent::forward(&extension) {
            Ok(code) => std::process::exit(code),
            Err(error) => {
                work_host::report_error(&format!("[para-pi-agent] {error}"));
                std::process::exit(1);
            }
        }
    }
    if first.as_deref() == Some(std::ffi::OsStr::new(work_update::native::gpui::APPLY_FLAG)) {
        let result = std::env::args_os()
            .nth(2)
            .ok_or_else(|| "缺少更新安装计划".to_owned())
            .and_then(|path| work_update::native::gpui::run_helper(std::path::Path::new(&path)));
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if matches!(arguments.as_slice(), [flag] if flag == "--help" || flag == "-h") {
        println!("{}", help());
        return;
    }
    let target = match parse(&arguments) {
        Ok(target) => target,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    // Hold the Windows instance mutex through startup and the GUI event loop.
    #[cfg(target_os = "windows")]
    let instance = match windows_instance::Instance::claim() {
        Ok(Some(instance)) => instance,
        Ok(None) => return,
        Err(error) => {
            work_host::report_error(&format!("[parapi] {error}"));
            std::process::exit(1);
        }
    };
    #[cfg(target_os = "windows")]
    let activation_message = instance.activation_message;
    // Apply the collaboration policy consistently for the whole desktop run.
    let _ = work_host::node_client::strict_security_mode();
    let enable_workers = !matches!(target, Target::Fixture);
    let workspace = match target {
        Target::Local => None,
        Target::Fixture => Some((data::Snapshot::fixture(), None)),
        Target::Connect(origin) => {
            let password = std::env::var("PARA_PI_PASSWORD").ok();
            match data::Node::connect(&origin, password.as_deref()) {
                Ok((snapshot, node)) => Some((snapshot, Some(node))),
                Err(error) => {
                    eprintln!("连接 {origin} 失败：{error}");
                    std::process::exit(1);
                }
            }
        }
    };

    let workers = enable_workers
        .then(|| {
            work_host::plugins::background::Supervisor::start(env!("CARGO_PKG_VERSION"))
                .inspect_err(|error| eprintln!("Plugin supervisor: {error}"))
                .ok()
        })
        .flatten();
    let app = Application::new().with_assets(icons::Icons);
    #[cfg(target_os = "macos")]
    app.on_reopen(|_| macos::show_workbench());
    app.run(move |cx: &mut App| {
        if let Some(workers) = workers {
            cx.set_global(PluginWorkers(workers));
        }
        gpui_component::init(cx);
        shell::editor::bind_keys(cx);
        Shell::bind_search_keys(cx);
        shell::project_management::bind_keys(cx);
        Shell::bind_settings_keys(cx);
        #[cfg(not(target_os = "macos"))]
        Shell::bind_browser_keys(cx);
        #[cfg(target_os = "macos")]
        macos::install_app_menu(cx);
        #[cfg(target_os = "windows")]
        windows_tray::initialize(activation_message, cx);
        #[cfg(target_os = "linux")]
        linux_tray::initialize(cx);
        updates::Updates::initialize(arguments, cx);
        if let Some((snapshot, node)) = workspace {
            open_workbench(snapshot, node, cx).expect("open workbench window");
        } else {
            shell::startup::open(cx).expect("open startup window");
        }
        cx.activate(true);
    });
}

fn open_workbench(
    snapshot: data::Snapshot,
    node: Option<data::Node>,
    cx: &mut App,
) -> gpui::Result<gpui::WindowHandle<gpui_component::Root>> {
    cx.open_window(window_options(cx), |window, cx| {
        let connected = node.is_some();
        let view = cx.new(|cx| Shell::new(snapshot, node, window.appearance(), cx));
        prepare_workbench(&view, window, cx, true);
        if connected {
            view.update(cx, |shell, cx| shell.show_startup_changelog(window, cx));
        }
        cx.new(|cx| Workbench::root(view, window, cx))
    })
}

fn workbench(root: &gpui_component::Root, cx: &App) -> Option<gpui::Entity<Shell>> {
    let workbench = Workbench::from_root(root)?;
    Some(workbench.read(cx).active())
}

fn window_options(cx: &App) -> WindowOptions {
    let preferred = size(px(1440.0), px(940.0));
    let minimum = size(px(520.0), px(480.0));
    let initial = cx.primary_display().map_or(preferred, |display| {
        let screen = display.bounds().size;
        // Leave space for the system menu, dock and window decorations on small displays.
        size(
            (screen.width - px(32.0)).max(minimum.width),
            (screen.height - px(96.0)).max(minimum.height),
        )
        .min(&preferred)
    });
    let bounds = Bounds::centered(None, initial, cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(minimum),
        titlebar: Some(TitlebarOptions {
            title: Some(PRODUCT_NAME.into()),
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: Some(point(px(12.0), px(13.0))),
        }),
        ..Default::default()
    }
}

fn prepare_workbench(
    view: &gpui::Entity<Shell>,
    window: &mut gpui::Window,
    cx: &mut App,
    ready: bool,
) {
    #[cfg(target_os = "macos")]
    macos::install(window);
    #[cfg(target_os = "windows")]
    windows_tray::install(window);
    window.on_window_should_close(cx, shell::exit_guard::close);
    #[cfg(target_os = "linux")]
    window.set_app_id("org.wscif.ai.agent.parapi");
    prepare_node_view(view, window, cx, ready);
    view.update(cx, |shell, _| {
        shell.update_window_activity(window);
        shell.focus_composer(window);
    });
}

fn prepare_node_view(
    view: &gpui::Entity<Shell>,
    window: &mut gpui::Window,
    cx: &mut App,
    ready: bool,
) {
    let weak = view.downgrade();
    window
        .observe_window_appearance(move |_, cx| {
            let _ = weak.update(cx, |_, cx| cx.notify());
        })
        .detach();
    view.update(cx, |shell, cx| {
        shell.observe_column_focus(window, cx);
        cx.observe_global::<updates::Updates>(|_, cx| cx.notify())
            .detach();
        shell.sync_update_network(cx);
        shell.watch_plugin_development_archive(cx);
        if ready {
            updates::Updates::start(shell.automatic_updates(), cx);
        }
        cx.observe_window_activation(window, |shell, window, cx| {
            if !Workbench::shows(cx.entity_id(), window, cx) {
                return;
            }
            shell.update_window_activity(window);
            shell.refresh_activity_clock(cx);
            cx.notify();
            if window.is_window_active() {
                shell.request_changes_refresh();
                shell.collaboration_activated(cx);
                shell.refresh_plugin_registrations(cx);
            } else if !shell.plugin_panel_window_active(window) {
                shell.suspend_plugin_inspector();
            }
        })
        .detach();
    });
}

enum Target {
    Local,
    Fixture,
    Connect(String),
}

fn parse(arguments: &[String]) -> Result<Target, String> {
    match arguments {
        [] => Ok(Target::Local),
        [flag] if flag == "--sample" => Ok(Target::Fixture),
        [flag, origin] if flag == "--connect" => Ok(Target::Connect(origin.clone())),
        _ => Err(help()),
    }
}

fn help() -> String {
    let executable = std::env::current_exe().ok();
    let name = executable
        .as_deref()
        .and_then(std::path::Path::file_name)
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or(env!("CARGO_BIN_NAME"));
    format!(
        "{PRODUCT_NAME} 桌面工作台\n\
用法：{name} [--sample | --connect HTTP(S)_ORIGIN]\n\
默认：检测 rpi 并打开本机工作区。\n\
--sample：打开布局样例。\n\
--connect：连接已运行的节点（密码从 PARA_PI_PASSWORD 读取）。"
    )
}
