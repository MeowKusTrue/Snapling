//! Tray icon through StatusNotifierItem: each menu row runs `snapling` with its flag, the way
//! compositor key bindings do.

use ksni::blocking::TrayMethods;
use ksni::menu::StandardItem;
use ksni::{Icon, MenuItem, Tray};

/// A menu row: title and the flag to run with; `None` is a separator.
pub type Row = Option<(String, &'static str)>;

struct Snapling {
    rows: Vec<Row>,
    icon: Icon,
    quit: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Tray for Snapling {
    fn id(&self) -> String {
        "snapling".into()
    }

    fn title(&self) -> String {
        "Snapling".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![Icon {
            width: self.icon.width,
            height: self.icon.height,
            data: self.icon.data.clone(),
        }]
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        self.rows
            .iter()
            .map(|row| match row {
                None => MenuItem::Separator,
                Some((label, flag)) => {
                    let flag = *flag;
                    StandardItem {
                        label: label.clone(),
                        activate: Box::new(move |s: &mut Self| {
                            if flag == "--quit" {
                                s.quit.store(true, std::sync::atomic::Ordering::Relaxed);
                            } else {
                                run(flag);
                            }
                        }),
                        ..Default::default()
                    }
                    .into()
                }
            })
            .collect()
    }
}

fn run(flag: &str) {
    if let Ok(exe) = std::env::current_exe()
        && let Ok(mut child) = std::process::Command::new(exe).arg(flag).spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// Shows the tray and never returns. `argb`: the icon, 32×32, alpha first.
pub fn run_forever(
    rows: Vec<Row>,
    argb: Vec<u8>,
    shutdown: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<(), String> {
    let icon = Icon {
        width: 32,
        height: 32,
        data: argb,
    };
    let quit =
        shutdown.unwrap_or_else(|| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let handle = Snapling {
        rows,
        icon,
        quit: quit.clone(),
    }
    .spawn()
    .map_err(|e| e.to_string())?;
    loop {
        std::thread::park_timeout(std::time::Duration::from_millis(200));
        if handle.is_closed() || quit.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(());
        }
    }
}
