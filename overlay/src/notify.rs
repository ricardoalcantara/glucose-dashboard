//! System notification and sound.

use std::thread;
use std::time::Duration;

use notify_rust::Notification;
use rodio::Source;
use rodio::source::SineWave;

use crate::glucose::Alert;

/// Keeps the last notification: a new one replaces it instead of piling up.
#[derive(Default)]
pub struct Notifier {
    #[cfg(target_os = "linux")]
    shown: Option<notify_rust::NotificationHandle>,
}

impl Notifier {
    pub fn send(&mut self, alert: &Alert) {
        // Sound goes first: it must not depend on the notification working.
        if alert.sound {
            thread::spawn(|| {
                if let Err(e) = beep() {
                    eprintln!("som: {e}");
                }
            });
        }

        let mut notification = Notification::new();
        notification.appname("Glicose").summary(&alert.title).body(&alert.body);
        #[cfg(target_os = "linux")]
        {
            // "Critical" shows over fullscreen apps and stays until dismissed.
            notification.icon("dialog-warning").urgency(notify_rust::Urgency::Critical);
            if let Some(previous) = self.shown.take() {
                previous.close();
            }
        }
        match notification.show() {
            #[cfg(target_os = "linux")]
            Ok(handle) => self.shown = Some(handle),
            #[cfg(not(target_os = "linux"))]
            Ok(_) => {}
            Err(e) => eprintln!("notificação: {e}"),
        }
    }
}

/// Three groups of three beeps.
fn beep() -> Result<(), Box<dyn std::error::Error>> {
    let mut sink = rodio::DeviceSinkBuilder::open_default_sink()?;
    sink.log_on_drop(false);
    for _ in 0..3 {
        for _ in 0..3 {
            sink.mixer().add(SineWave::new(880.0).amplify(0.4).take_duration(Duration::from_millis(150)));
            thread::sleep(Duration::from_millis(250));
        }
        thread::sleep(Duration::from_millis(400));
    }
    Ok(())
}
