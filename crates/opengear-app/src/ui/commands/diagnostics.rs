//! Health checks and the anonymous report.

use crate::ui::backend::BackendEngine;
use opengear_platform::is_elevated;
use serde_json::{Value, json};

fn mask_user_profile(text: &str) -> String {
    match std::env::var("USERPROFILE") {
        Ok(home) if home.len() > 3 => {
            let masked = text.replace(&home, "%USERPROFILE%");
            masked.replace(&home.replace('\\', "/"), "%USERPROFILE%")
        }
        _ => text.to_string(),
    }
}

/// Mask user home directories, OS username, and long hex serial substrings from shareable logs.
fn mask_sensitive_data(text: &str) -> String {
    let mut out = mask_user_profile(text);
    if let Ok(user) = std::env::var("USERNAME")
        && user.len() >= 3
    {
        out = out.replace(&format!("\\{user}\\"), "\\%USERNAME%\\");
        out = out.replace(&format!("/{user}/"), "/%USERNAME%/");
    }
    // Redact long hex device serial tokens (>= 16 hex digits such as Corsair sub0_<SERIAL>).
    let mut masked = String::with_capacity(out.len());
    let mut run = 0usize;
    let mut buf = String::new();
    for ch in out.chars() {
        if ch.is_ascii_hexdigit() {
            run += 1;
            buf.push(ch);
        } else {
            if run >= 16 {
                masked.push_str(&buf[..4]);
                masked.push_str("***");
                masked.push_str(&buf[buf.len() - 4..]);
            } else {
                masked.push_str(&buf);
            }
            buf.clear();
            run = 0;
            masked.push(ch);
        }
    }
    if run >= 16 {
        masked.push_str(&buf[..4]);
        masked.push_str("***");
        masked.push_str(&buf[buf.len() - 4..]);
    } else {
        masked.push_str(&buf);
    }
    masked
}

impl BackendEngine {
    pub(super) fn diagnostics_json(&mut self) -> Value {
        let mut checks: Vec<Value> = Vec::new();
        let mut push = |id: &str, label: &str, status: &str, detail: String, action: Value| {
            checks.push(json!({ "id": id, "label": label, "status": status, "detail": detail, "action": action }));
        };

        let admin = is_elevated();
        push(
            "admin",
            "Droits administrateur",
            if admin { "ok" } else { "warn" },
            if admin {
                "OpenGear tourne en administrateur : ventilateurs, RGB de la RAM et capteurs avancés sont disponibles.".into()
            } else {
                "Sans droits administrateur, le contrôle des ventilateurs, le RGB de la RAM et certains capteurs sont désactivés.".into()
            },
            if admin {
                Value::Null
            } else {
                json!({ "label": "Relancer en administrateur", "cmd": "relaunch_admin", "payload": {} })
            },
        );

        let (st, detail, action) = match opengear_platform::pawnio::pawnio_availability() {
            opengear_platform::PawnIoAvailability::Ready => ("ok", "Pilote signé PawnIO actif (capteurs CPU, SMBus, SuperIO).".to_string(), Value::Null),
            opengear_platform::PawnIoAvailability::NeedsAdmin => (
                "warn",
                "Le pilote PawnIO est installé mais nécessite les droits administrateur.".to_string(),
                Value::Null,
            ),
            opengear_platform::PawnIoAvailability::NotInstalled => (
                "warn",
                "Le pilote signé PawnIO n'est pas installé : température CPU native, RAM RGB et ventilateurs directs indisponibles.".to_string(),
                json!({ "label": "Installer PawnIO", "cmd": "pawnio_install", "payload": {} }),
            ),
        };
        push("pawnio", "Pilote matériel PawnIO", st, detail, action);

        if let Some(model) =
            crate::ui::backend::cooling::device_cooling_owner(&mut self.driver_devices)
        {
            push(
                "device_cooling",
                "Ventilateurs de l'appareil",
                "ok",
                format!("Ventilateurs pilotés par « {model} »."),
                Value::Null,
            );
        } else if let Some(cs) = self.curve_states.values().next() {
            push(
                "asus_wmi",
                "Interface ventilateurs carte mère (WMI)",
                if cs.available { "ok" } else { "warn" },
                cs.message.clone(),
                Value::Null,
            );
        } else {
            push(
                "asus_wmi",
                "Interface ventilateurs carte mère (WMI)",
                "warn",
                if admin {
                    "Aucun contrôleur de courbes carte mère détecté.".into()
                } else {
                    "Droits administrateur requis pour le contrôle WMI carte mère.".into()
                },
                Value::Null,
            );
        }

        let sensors = self.latest_sensors();
        push(
            "sensors",
            "Capteurs de température",
            if sensors.available { "ok" } else { "warn" },
            if sensors.available {
                format!("Source : {}", sensors.source)
            } else {
                "Aucune source de capteurs : installe LibreHardwareMonitor ou PawnIO pour les températures.".into()
            },
            Value::Null,
        );

        let n_dev = self.driver_devices.len();
        push(
            "devices",
            "Appareils compatibles",
            if n_dev > 0 { "ok" } else { "warn" },
            if n_dev > 0 {
                format!("{n_dev} appareil(s) piloté(s).")
            } else {
                "Aucun appareil compatible détecté. Vérifie les branchements et ferme iCUE / G HUB / Armoury Crate.".into()
            },
            json!({ "label": "Relancer la détection", "cmd": "reconnect_all", "payload": {} }),
        );

        if !self.is_laptop
            && !self
                .driver_devices
                .iter()
                .any(|d| d.info().id.starts_with("asus_aura:"))
        {
            push(
                "aura",
                "Contrôleur ASUS Aura",
                "warn",
                "Aucun contrôleur ASUS Aura USB détecté (ou utilisé par Armoury Crate).".into(),
                Value::Null,
            );
        }

        let needs_engine = {
            let p = self.config.active_profile_mut();
            p.socd.enabled
                || p.key_chatter_ms > 0
                || p.mouse_debounce_ms > 0
                || p.win_lock
                || !p.bindings.is_empty()
                || !p.mouse_bindings.is_empty()
                || p.layers.values().any(|m| !m.is_empty())
                || p.mouse_layers.values().any(|m| !m.is_empty())
        };
        let engine_ok = self.input_engine.is_running();
        push(
            "input",
            "Moteur clavier (remaps, macros, SOCD)",
            if !needs_engine || engine_ok {
                "ok"
            } else {
                "error"
            },
            if engine_ok {
                "Actif.".into()
            } else if needs_engine {
                "Des assignations sont configurées mais le moteur clavier ne tourne pas.".into()
            } else {
                "Inactif (aucune assignation configurée).".into()
            },
            if needs_engine && !engine_ok {
                json!({ "label": "Démarrer le moteur", "cmd": "input_set_enabled", "payload": { "enabled": true } })
            } else {
                Value::Null
            },
        );

        match &self.config_warning {
            Some(w) => push(
                "config",
                "Fichier de profils",
                "error",
                w.clone(),
                Value::Null,
            ),
            None => push(
                "config",
                "Fichier de profils",
                "ok",
                format!("Profils enregistrés dans {}", self.config_path.display()),
                Value::Null,
            ),
        }

        json!({ "checks": checks })
    }

    pub(super) fn diagnostic_report(&mut self) -> String {
        use std::fmt::Write as _;
        let mut r = String::new();
        let s = &self.telemetry.static_info;
        let _ = writeln!(
            r,
            "=== Rapport de diagnostic OpenGear {} ===",
            env!("CARGO_PKG_VERSION")
        );
        let _ = writeln!(
            r,
            "Carte mère : {} (BIOS {})",
            s.motherboard, s.bios_version
        );
        let _ = writeln!(
            r,
            "CPU : {} | GPU : {} | RAM : {:.0} Go",
            s.cpu_name, s.gpu_name, s.ram_total_gb
        );
        let _ = writeln!(
            r,
            "Administrateur : {} | Mode UI : {}",
            is_elevated(),
            self.config.ui_mode
        );
        let _ = writeln!(r, "\n--- Appareils pilotés ---");
        for dev in &self.driver_devices {
            let info = dev.info();
            let st = dev.status();
            let _ = writeln!(
                r,
                "{} {} ({}, {:?}, {:?}) FW {}",
                info.vendor,
                info.model,
                info.id,
                info.kind,
                info.connection,
                info.firmware.as_deref().unwrap_or("—"),
            );
            if let Some(pct) = st.battery_pct {
                let _ = writeln!(r, "  Batterie : {pct}% (en charge={:?})", st.charging);
            }
            for line in dev.diagnostic_lines() {
                let _ = writeln!(r, "  {line}");
            }
        }
        if self.laptop_battery.present {
            let b = &self.laptop_battery;
            let _ = writeln!(
                r,
                "Portable : Bat={:?}% (Santé={:?}%, Cycles={:?}, Secteur={})",
                b.percent, b.health_pct, b.cycle_count, b.ac_online,
            );
        }
        let (socd_n, inj_ok, inj_fail) = self.input_engine.injection_stats();
        let _ = writeln!(
            r,
            "Moteur clavier : actif={} | Snap Tap résolutions={} | injections OK={} refusées={}",
            self.input_engine.is_running(),
            socd_n,
            inj_ok,
            inj_fail
        );
        let _ = writeln!(r, "\n--- Diagnostic ---");
        if let Some(checks) = self.diagnostics_json()["checks"].as_array() {
            for c in checks {
                let _ = writeln!(
                    r,
                    "[{}] {} — {}",
                    c["status"].as_str().unwrap_or("?").to_uppercase(),
                    c["label"].as_str().unwrap_or(""),
                    c["detail"].as_str().unwrap_or("")
                );
            }
        }
        let _ = writeln!(
            r,
            "\n--- Fin du journal ({}) ---",
            crate::app_log::log_path().display()
        );
        let _ = writeln!(r, "{}", crate::app_log::tail(60));
        mask_sensitive_data(&r)
    }

    pub(super) fn export_anonymous_report(&mut self) -> std::result::Result<Value, String> {
        let mut text = self.diagnostic_report();
        if let Ok(selftest) =
            std::fs::read_to_string(std::env::temp_dir().join("opengear_selftest.txt"))
        {
            text.push_str("\n--- Dernier Auto-Test Matériel ---\n");
            text.push_str(&mask_sensitive_data(&selftest));
        }
        let path = std::env::temp_dir().join("opengear_anonymous_report.txt");
        std::fs::write(&path, &text)
            .map_err(|e| format!("Écriture du rapport impossible : {e}"))?;
        Ok(json!({
            "path": mask_user_profile(&path.display().to_string()),
            "text": text,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_profile_is_masked_in_reports() {
        if let Ok(home) = std::env::var("USERPROFILE") {
            let text = format!(r"cfg: {home}\AppData\Roaming\OpenGear\x.toml");
            let masked = mask_user_profile(&text);
            assert!(!masked.contains(&home));
            assert!(masked.contains("%USERPROFILE%"));
        }
    }

    #[test]
    fn mask_sensitive_data_redacts_home_user_and_hex_serials() {
        let mut sample =
            String::from("dev serial F50019035FFDAB88AA17884605038014 ok; short ABCDEF01 kept");
        if let Ok(home) = std::env::var("USERPROFILE") {
            sample.push_str(&format!(r"; cfg {home}\OpenGear"));
        }
        if let Ok(user) = std::env::var("USERNAME") {
            sample.push_str(&format!(r"; extra D:\Tmp\{user}\logs"));
        }
        let masked = mask_sensitive_data(&sample);
        assert!(!masked.contains("F50019035FFDAB88AA17884605038014"));
        assert!(masked.contains("F500***8014"));
        assert!(masked.contains("ABCDEF01"));
        if let Ok(home) = std::env::var("USERPROFILE") {
            assert!(!masked.contains(&home));
        }
        if let Ok(user) = std::env::var("USERNAME")
            && user.len() >= 3
        {
            assert!(!masked.contains(&format!(r"\{user}\")));
            assert!(masked.contains(r"\%USERNAME%\"));
        }
        let defaults = opengear_core::profile::AppConfig::default();
        assert_eq!(defaults.language, "fr");
        assert!(!defaults.openrgb_server_enabled);
    }
}
