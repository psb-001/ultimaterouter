//! Native macOS status item. Sampling runs on the gateway bridge, outside AppKit's callbacks.

use std::sync::{Arc, OnceLock, Weak};

use parking_lot::Mutex;
use rune::{AppHandle, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use ur_core::UsageSummary;
use ur_storage::Storage;

use crate::state::{AppState, NavPage, format_cost_usd, format_tokens_compact, format_u64_commas};

pub struct MenuBar {
    tray: Arc<Tray>,
    snapshot: Arc<Mutex<Reading>>,
    system: System,
    pid: Pid,
    sampled: bool,
    title: String,
}

#[derive(Default)]
struct Reading {
    gateway_running: bool,
    usage: Option<UsageSummary>,
    desktop_cpu: Option<f32>,
    desktop_memory: Option<u64>,
    mac_cpu: Option<f32>,
    mac_memory_used: u64,
    mac_memory_total: u64,
}

impl MenuBar {
    pub fn new(app: AppHandle<AppState>) -> Result<Self, rune::TrayError> {
        let snapshot = Arc::new(Mutex::new(Reading::default()));
        let tray_ref = Arc::new(OnceLock::<Weak<Tray>>::new());
        let spec = TraySpec::new(
            "com.ultimaterouter.desktop.usage",
            "Ultimate Router",
            router_icon(),
        )
        .tooltip("Ultimate Router")
        .menu_on_primary_click(true)
        .menu(snapshot.lock().menu());
        let callback_snapshot = snapshot.clone();
        let callback_tray = tray_ref.clone();
        let tray = Arc::new(Tray::new(spec, move |event| match event {
            TrayEvent::MenuOpened => {
                if let Some(tray) = callback_tray.get().and_then(Weak::upgrade) {
                    let items = callback_snapshot.lock().menu();
                    tray.set_menu(items);
                }
            }
            TrayEvent::Activate { .. } => app.open(),
            TrayEvent::Menu(id) => match id.as_str() {
                "open" => app.open(),
                "usage" => {
                    app.update(|s, tx| {
                        tx.instant();
                        s.open_dropdown = None;
                        s.page = NavPage::Usage;
                    });
                    app.open();
                }
                "quit" => app.quit(),
                _ => {}
            },
            _ => {}
        })?);
        let _ = tray_ref.set(Arc::downgrade(&tray));
        tray.set_title("");
        Ok(Self {
            tray,
            snapshot,
            system: System::new(),
            pid: Pid::from_u32(std::process::id()),
            sampled: false,
            title: String::new(),
        })
    }

    pub fn refresh(&mut self, storage: &Storage, gateway_running: bool) {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[self.pid]),
            true,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        let process = self.system.process(self.pid);
        let reading = Reading {
            gateway_running,
            usage: storage.get_usage_summary(1).ok(),
            desktop_cpu: process.filter(|_| self.sampled).map(|p| p.cpu_usage()),
            desktop_memory: process.map(|p| p.memory()),
            mac_cpu: self.sampled.then(|| self.system.global_cpu_usage()),
            mac_memory_used: self.system.used_memory(),
            mac_memory_total: self.system.total_memory(),
        };
        self.sampled = true;
        let title = reading.title();
        *self.snapshot.lock() = reading;
        if self.title != title {
            self.tray.set_title(title.clone());
            self.title = title;
        }
    }
}

impl Reading {
    fn title(&self) -> String {
        let Some(usage) = &self.usage else {
            return String::new();
        };
        format!("{} tok", format_tokens_compact(usage.total_tokens))
    }

    fn menu(&self) -> Vec<TrayItem> {
        const MIB: f64 = 1024.0 * 1024.0;
        const GIB: f64 = MIB * 1024.0;
        let mut items = vec![
            TrayItem::action(
                "status",
                if self.gateway_running {
                    "Gateway online"
                } else {
                    "Gateway offline"
                },
            )
            .enabled(false),
            TrayItem::Separator,
        ];
        if let Some(usage) = &self.usage {
            items.extend([
                TrayItem::action(
                    "tokens",
                    format!(
                        "{} tokens today (UTC)",
                        format_u64_commas(usage.total_tokens)
                    ),
                )
                .enabled(false),
                TrayItem::action(
                    "breakdown",
                    format!(
                        "{} input  ·  {} output",
                        format_u64_commas(usage.total_input_tokens),
                        format_u64_commas(usage.total_output_tokens)
                    ),
                )
                .enabled(false),
                TrayItem::action(
                    "requests",
                    format!(
                        "{} requests  ·  {} estimated",
                        format_u64_commas(usage.total_requests),
                        format_cost_usd(usage.total_cost_usd)
                    ),
                )
                .enabled(false),
            ]);
        } else {
            items.push(TrayItem::action("tokens", "Token usage unavailable").enabled(false));
        }
        if let (Some(cpu), Some(memory)) = (self.desktop_cpu, self.desktop_memory) {
            items.push(TrayItem::Separator);
            items.push(
                TrayItem::action(
                    "desktop-resources",
                    format!(
                        "Desktop  ·  {cpu:.1}% CPU  ·  {:.0} MiB RAM",
                        memory as f64 / MIB
                    ),
                )
                .enabled(false),
            );
        }
        if let Some(cpu) = self.mac_cpu
            && self.mac_memory_total > 0
        {
            items.push(
                TrayItem::action(
                    "mac-resources",
                    format!(
                        "Mac  ·  {cpu:.0}% CPU  ·  {:.1} / {:.1} GiB RAM",
                        self.mac_memory_used as f64 / GIB,
                        self.mac_memory_total as f64 / GIB
                    ),
                )
                .enabled(false),
            );
        }
        items.extend([
            TrayItem::Separator,
            TrayItem::action("usage", "View usage"),
            TrayItem::action("open", "Open Ultimate Router"),
            TrayItem::action("quit", "Quit Ultimate Router"),
        ]);
        items
    }
}

fn router_icon() -> TrayIcon {
    const SIZE: u32 = 44;
    let routes = [
        ((9.0, 10.0), (22.0, 22.0)),
        ((9.0, 34.0), (22.0, 22.0)),
        ((22.0, 22.0), (35.0, 22.0)),
    ];
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let mut coverage = 0.0_f32;
            for ((ax, ay), (bx, by)) in routes {
                let (dx, dy) = (bx - ax, by - ay);
                let u = (((p.0 - ax) * dx + (p.1 - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                let distance = (p.0 - (ax + u * dx)).hypot(p.1 - (ay + u * dy));
                coverage = coverage.max((2.1 - distance).clamp(0.0, 1.0));
            }
            for (cx, cy) in [(9.0, 10.0), (9.0, 34.0), (22.0, 22.0), (35.0, 22.0)] {
                coverage = coverage.max((4.1 - (p.0 - cx).hypot(p.1 - cy)).clamp(0.0, 1.0));
            }
            rgba.extend([0, 0, 0, (coverage * 255.0) as u8]);
        }
    }
    TrayIcon::rgba(SIZE, SIZE, rgba).template(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_labels_use_persisted_utc_totals_and_scope_resource_readings() {
        let usage = AppState::demo_seeded().usage;
        let expected = format_u64_commas(usage.total_tokens);
        let expected_title = format!("{} tok", format_tokens_compact(usage.total_tokens));
        let reading = Reading {
            gateway_running: true,
            usage: Some(usage),
            desktop_cpu: Some(9.4),
            desktop_memory: Some(32 * 1024 * 1024),
            mac_cpu: Some(12.0),
            mac_memory_used: 4 * 1024 * 1024 * 1024,
            mac_memory_total: 8 * 1024 * 1024 * 1024,
        };
        assert_eq!(reading.title(), expected_title);
        let items = reading.menu();
        let label = |wanted: &str| {
            items.iter().find_map(|item| match item {
                TrayItem::Action {
                    id,
                    label,
                    enabled: false,
                } if id == wanted => Some(label.as_str()),
                _ => None,
            })
        };
        assert_eq!(
            label("tokens"),
            Some(format!("{expected} tokens today (UTC)").as_str())
        );
        assert_eq!(
            label("desktop-resources"),
            Some("Desktop  ·  9.4% CPU  ·  32 MiB RAM")
        );
        assert_eq!(
            label("mac-resources"),
            Some("Mac  ·  12% CPU  ·  4.0 / 8.0 GiB RAM")
        );
        assert!(Reading::default().title().is_empty());
    }
}
