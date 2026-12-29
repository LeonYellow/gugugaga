//! GuguGaga's main process.
//!
//! The main thread owns the native AppKit windows, menus, dialogs and built-in browser views.
//! [`backend`] answers what the interface and paired phone browsers ask, on threads of its own.
//! The same program is also the `gugugaga` command, the process that keeps terminals alive, and
//! what agents report to.

#[cfg(not(target_os = "macos"))]
compile_error!("gugugaga-app only supports macOS so far");

#[global_allocator]
static HEAP: gugugaga_kit::memory::Heap = gugugaga_kit::memory::Heap;

mod backend;
mod banners;
mod cli;
mod clipboard;
mod desk;
mod dialogs;
mod guests;
mod host;
mod menu;
mod report;
mod system;
mod terminals;
mod windows;

use serde_json::{json, Value};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};

/// What other threads and native callbacks hand to the main thread.
pub enum UserEvent {
    /// A request from the backend.
    Backend(Value),
    /// A menu item was chosen.
    Menu(String),
    /// Place a built-in WebKit guest view inside window `0`.
    Place(u32, Value),
    /// A window may have changed in a way tao does not report, such as minimizing.
    Refresh,
    /// A native callback answered the backend's request `id`.
    Reply(u64, Value),
    /// Something for the native interface to do, which lives on the main thread.
    Desk(desk::Task),
}

fn main() {
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next().unwrap_or_default();
    if first == cli::ARGUMENT {
        std::process::exit(cli::run(
            arguments
                .map(|it| it.to_string_lossy().into_owned())
                .collect(),
        ));
    }
    if first == report::ARGUMENT {
        return report::run(arguments);
    }
    if first == terminals::ARGUMENT {
        let socket = arguments.next().unwrap_or_default();
        if let Err(error) = terminals::host::run(socket.as_ref()) {
            eprintln!("[terminals] {error}");
            std::process::exit(1);
        }
        return;
    }
    // Tests and screenshots run without taking the user's focus, a Dock icon or their clipboard.
    let background = std::env::var("GUGUGAGA_BACKGROUND_LAUNCH").is_ok_and(|value| value == "1");
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    if background {
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
        event_loop.set_activate_ignoring_other_apps(false);
    }
    let proxy = event_loop.create_proxy();
    host::keep_log(&std::path::PathBuf::from(
        std::env::var_os("HOME").unwrap_or_default(),
    ));

    let backend = backend::Backend::start(proxy.clone(), background);
    let menu_proxy = proxy.clone();
    muda::MenuEvent::set_event_handler(Some(move |event: muda::MenuEvent| {
        let _ = menu_proxy.send_event(UserEvent::Menu(event.id.0));
    }));
    system::observe(&proxy, &backend);
    if !background {
        banners::listen(&backend);
    }

    let mut windows = windows::Windows::new(backend.clone(), proxy.clone(), background);
    let mut guests = guests::Guests::new(backend.clone(), proxy.clone(), background);
    let mut menus = menu::Menus::default();

    event_loop.run(move |event, target, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => backend.event(&system::hello(background)),
            Event::UserEvent(UserEvent::Backend(message)) => {
                let id = message["id"].as_u64();
                let result = match message["op"].as_str().unwrap_or_default() {
                    "app.exit" => {
                        std::process::exit(message["code"].as_i64().unwrap_or(0) as i32);
                    }
                    op if op.starts_with("window.") => windows.handle(op, &message, target),
                    op if op.starts_with("guest.")
                        || op.starts_with("store.")
                        || op.starts_with("render.") =>
                    {
                        guests.handle(op, &message, &windows)
                    }
                    op if op.starts_with("desk.") => Some(desk::handle(op, &message)),
                    op if op.starts_with("menu.") => menus.handle(op, &message, &windows),
                    op if op.starts_with("dialog.") => {
                        dialogs::handle(op, &message, &windows, &proxy)
                    }
                    op if op.starts_with("banner.") => banners::handle(op, &message, &proxy),
                    op if op.starts_with("clipboard.") => {
                        clipboard::handle(op, &message, background)
                    }
                    op => system::handle(op, &message, target, &proxy),
                };
                // `None`: a native callback replies later.
                if let (Some(id), Some(result)) = (id, result) {
                    backend.event(&json!({ "re": id, "value": result }));
                }
            }
            Event::UserEvent(UserEvent::Reply(id, value)) => {
                backend.event(&json!({ "re": id, "value": value }))
            }
            Event::UserEvent(UserEvent::Desk(task)) => desk::enter(task),
            Event::UserEvent(UserEvent::Menu(id)) => {
                backend.event(&json!({ "ev": "menu", "item": id }));
            }
            Event::UserEvent(UserEvent::Place(id, place)) => guests.place(id, &place),
            Event::UserEvent(UserEvent::Refresh) => windows.refresh(),
            Event::WindowEvent {
                window_id, event, ..
            } => match event {
                WindowEvent::CloseRequested => windows.close_requested(window_id),
                WindowEvent::ThemeChanged(_) => backend.event(&system::theme()),
                WindowEvent::Focused(_)
                | WindowEvent::Moved(_)
                | WindowEvent::Resized(_)
                | WindowEvent::ScaleFactorChanged { .. } => windows.refresh(),
                _ => {}
            },
            Event::Opened { urls } => {
                let urls: Vec<String> = urls.iter().map(ToString::to_string).collect();
                backend.event(&json!({ "ev": "opened", "urls": urls }));
            }
            Event::Reopen {
                has_visible_windows,
                ..
            } => backend
                .event(&json!({ "ev": "activate", "hasVisibleWindows": has_visible_windows })),
            _ => {}
        }
    });
}
