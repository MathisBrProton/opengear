// Mock WebView IPC bridge for offline UI review (`tools/ui-harness/serve.py`).
// `normal` is deliberately DENSE (full keyboard, seven devices, every voice/fan setting) so that
// the harness shows the real height of each screen, not a flattering one.
(() => {
  const qs = new URLSearchParams(location.search);
  const scen = qs.get("scen") || "normal";
  const lang = qs.get("lang") || "fr";
  const mode = qs.get("mode") || "expert";

  const makeCurve = () => ([
    { temp_c: 30, duty_pct: 35 }, { temp_c: 40, duty_pct: 40 },
    { temp_c: 50, duty_pct: 50 }, { temp_c: 60, duty_pct: 62 },
    { temp_c: 70, duty_pct: 75 }, { temp_c: 78, duty_pct: 85 },
    { temp_c: 85, duty_pct: 95 }, { temp_c: 92, duty_pct: 100 },
  ]);

  // Setting builders, same JSON shape as `opengear_core::driver::Setting`.
  const S = (id, label, section, value, control, extra = {}) => ({ id, label, section, value, control, level: "simple", persistence: "device", ...extra });
  const toggle = (id, label, section, value, extra) => S(id, label, section, value, { type: "toggle" }, extra);
  const slider = (id, label, section, value, min, max, step, unit, extra) => S(id, label, section, value, { type: "slider", min, max, step, unit }, extra);
  const choice = (id, label, section, value, options, extra) => S(id, label, section, value, { type: "choice", options: options.map(([i, l]) => ({ id: i, label: l })) }, extra);
  const X = { level: "expert" };
  const connected = { connected: true, battery_pct: null, charging: null, battery_hours: null };

  // ISO TKL board, AZERTY labels.
  const KEYS = [];
  const key = (code, id, label, x, y, w = 1, h = 1) => KEYS.push({ code, id, label, x, y, w, h, led_index: KEYS.length, norm_x: (x + w / 2) / 18.25, norm_y: (y + h / 2) / 6.5 });
  const row = (y, x, list) => list.forEach(([code, id, label, w = 1]) => { key(code, id, label, x, y, w); x += w; });
  key("Escape", "ESC", "Échap", 0, 0);
  [2, 3, 4, 5, 6.5, 7.5, 8.5, 9.5, 11, 12, 13, 14].forEach((x, i) => key(`F${i + 1}`, `F${i + 1}`, `F${i + 1}`, x, 0));
  row(0, 15.25, [["PrintScreen", "PRINTSCREEN", "Impr"], ["ScrollLock", "SCROLLLOCK", "Défil"], ["Pause", "PAUSE", "Pause"]]);
  row(1.5, 0, [["Backquote", "GRAVE", "²"], ..."&é\"'(-è_çà)=".split("").map((c, i) => [["Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9", "Digit0", "Minus", "Equal"][i], ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "MINUS", "EQUAL"][i], c]), ["Backspace", "BACKSPACE", "Retour", 2]]);
  row(2.5, 0, [["Tab", "TAB", "Tab", 1.5], ..."AZERTYUIOP^$".split("").map((c, i) => [["KeyQ", "KeyW", "KeyE", "KeyR", "KeyT", "KeyY", "KeyU", "KeyI", "KeyO", "KeyP", "BracketLeft", "BracketRight"][i], "QWERTYUIOP"[i] || ["LBRACKET", "RBRACKET"][i - 10], c])]);
  key("Enter", "ENTER", "Entrée", 13.75, 2.5, 1.25, 2);
  row(3.5, 0, [["CapsLock", "CAPSLOCK", "Verr. maj", 1.75], ..."QSDFGHJKLMù*".split("").map((c, i) => [["KeyA", "KeyS", "KeyD", "KeyF", "KeyG", "KeyH", "KeyJ", "KeyK", "KeyL", "Semicolon", "Quote", "Backslash"][i], "ASDFGHJKL"[i] || ["SEMICOLON", "APOSTROPHE", "NONUSHASH"][i - 9], c])]);
  row(4.5, 0, [["ShiftLeft", "LSHIFT", "Maj", 1.25], ["IntlBackslash", "NONUSBACKSLASH", "<"], ..."WXCVBN,;:!".split("").map((c, i) => [["KeyZ", "KeyX", "KeyC", "KeyV", "KeyB", "KeyN", "KeyM", "Comma", "Period", "Slash"][i], ["Z", "X", "C", "V", "B", "N", "M", "COMMA", "DOT", "SLASH"][i], c]), ["ShiftRight", "RSHIFT", "Maj", 2.75]]);
  row(5.5, 0, [["ControlLeft", "LCTRL", "Ctrl", 1.25], ["MetaLeft", "LWIN", "Win", 1.25], ["AltLeft", "LALT", "Alt", 1.25], ["Space", "SPACE", "Espace", 6.25], ["AltRight", "RALT", "Alt Gr", 1.25], ["MetaRight", "RWIN", "Win", 1.25], ["ContextMenu", "MENU", "Menu", 1.25], ["ControlRight", "RCTRL", "Ctrl", 1.25]]);
  row(1.5, 15.25, [["Insert", "INSERT", "Inser"], ["Home", "HOME", "Début"], ["PageUp", "PAGEUP", "Pg préc"]]);
  row(2.5, 15.25, [["Delete", "DELETE", "Suppr"], ["End", "END", "Fin"], ["PageDown", "PAGEDOWN", "Pg suiv"]]);
  key("ArrowUp", "UP", "↑", 16.25, 4.5);
  row(5.5, 15.25, [["ArrowLeft", "LEFT", "←"], ["ArrowDown", "DOWN", "↓"], ["ArrowRight", "RIGHT", "→"]]);

  const ms = [["1", "1 ms"], ["5", "5 ms"], ["10", "10 ms"], ["15", "15 ms"], ["20", "20 ms"], ["30", "30 ms"]];
  const linear = (id, name, n, resizable = null) => ({ id, name, resizable, leds: Array.from({ length: n }, (_, i) => ({ x: (i + 0.5) / n, y: 0.5, key_code: null })) });
  const column = (id, name, n, x) => ({ id, name, resizable: null, leds: Array.from({ length: n }, (_, i) => ({ x, y: i / (n - 1), key_code: null })) });
  const HW = (id, label, zones, colors, speed) => ({ id, label, zones, params: { colors, speed, direction: false, savable: true } });

  const MOCK_DEVICES = scen === "empty" ? [] : [
    {
      info: { id: "corsair:k70", vendor: "Corsair", model: "CORSAIR K70 RGB TKL", kind: "keyboard", connection: "usb", firmware: "1.8.25" },
      status: connected,
      settings: [
        choice("polling_rate", "Fréquence d'envoi", "performance", "8000", [["125", "125 Hz"], ["250", "250 Hz"], ["500", "500 Hz"], ["1000", "1 kHz"], ["2000", "2 kHz"], ["4000", "4 kHz"], ["8000", "8 kHz"]], { help: "Plus haut = moins de latence, un peu plus de charge processeur." }),
        slider("hw_brightness", "Luminosité matérielle", "lighting", 80, 0, 100, 1, "%"),
        choice("corsair.hw_profile", "Profil interne", "general", "0", [["0", "Profil 1"], ["1", "Profil 2"], ["2", "Profil 3"]]),
        toggle("win_lock", "Bloquer la touche Windows (dans le clavier)", "input", false),
        toggle("corsair.wl_alttab", "Bloquer aussi Alt+Tab", "input", false, X),
        toggle("corsair.wl_altf4", "Bloquer aussi Alt+F4", "input", true, X),
        toggle("corsair.wl_shifttab", "Bloquer aussi Maj+Tab", "input", false, X),
        toggle("hw_socd", "FlashTap (priorité des touches opposées dans le clavier)", "input", false, { help: "Le clavier gère lui-même deux touches opposées enfoncées." }),
        choice("corsair.flashtap_mode", "Mode FlashTap", "input", "1", [["0", "Neutre"], ["1", "Dernière touche prioritaire"], ["2", "Première touche prioritaire"]]),
        toggle("corsair.game_mode", "Mode Jeu", "performance", false),
        toggle("corsair.debounce", "Anti-rebond matériel (appui)", "input", true, X),
        choice("corsair.debounce_ms", "Délai anti-rebond (appui)", "input", "5", ms, { ...X, help: "Plus bas = plus réactif, mais risque de doubles frappes." }),
        toggle("corsair.rel_debounce", "Anti-rebond matériel (relâchement)", "input", false, X),
        choice("corsair.rel_debounce_ms", "Délai anti-rebond (relâchement)", "input", "5", ms, X),
        toggle("corsair.ms_lighting", "Windows Dynamic Lighting", "lighting", false, X),
        S("corsair.ind_caps", "Voyant Verr. maj", "lighting", "#FF1848", { type: "color" }, X),
        S("corsair.ind_scroll", "Voyant Arrêt défil", "lighting", "#FF1848", { type: "color" }, X),
        S("corsair.ind_win", "Voyant touche Windows bloquée", "lighting", "#FF1848", { type: "color" }, X),
      ],
      specs: [
        { label: "Disposition", value: "ISO (lu dans le clavier)", expert: false, mono: false },
        { label: "Interrupteur tournoi", value: "Désactivé", expert: false, mono: false },
        { label: "Protocole", value: "Bragi v2", expert: true, mono: true },
        { label: "Bootloader", value: "1.2.11", expert: true, mono: true },
      ],
      lighting: {
        zones: [{ id: "keys", name: "Touches", resizable: null, leds: KEYS.map((k) => ({ x: k.norm_x, y: k.norm_y, key_code: k.code })) }],
        hardware_effects: ["Statique", "Vague arc-en-ciel", "Respiration", "Pluie", "Spirale", "Visière"].map((l, i) => HW(`hw${i}`, l, ["keys"], [1, 2], [1, 5])),
        max_fps: 30,
        placement: { x: 0.08, y: 0.42, width: 0.5, height: 0.3, rotation_deg: 0 },
      },
    },
    {
      info: { id: "logitech:prox", vendor: "Logitech", model: "PRO X SUPERLIGHT 2", kind: "mouse", connection: "wireless", firmware: "32.1.14" },
      status: { connected: true, battery_pct: 68, charging: false, battery_hours: 62 },
      battery_model: { estimated_hours: 62.4, sensor_mw: 2.1, mcu_mw: 1.4, radio_mw: 3.2, capacity_mwh: 520 },
      settings: [
        choice("polling_rate", "Fréquence d'envoi", "performance", "1000", [["125", "125 Hz"], ["500", "500 Hz"], ["1000", "1 kHz"], ["2000", "2 kHz"], ["4000", "4 kHz"], ["8000", "8 kHz"]]),
        choice("logitech.onboard_mode", "Mode de la mémoire interne", "general", "host", [["host", "OpenGear"], ["onboard", "Souris"]]),
        toggle("logitech.hybrid", "Interrupteurs optiques seuls", "performance", false, { ...X, help: "Moins de latence au clic, un peu moins d'autonomie." }),
      ],
      specs: [{ label: "Capteur", value: "HERO 2", expert: false, mono: false }, { label: "Récepteur", value: "LIGHTSPEED (C547)", expert: true, mono: true }],
      pointer: { dpi_x: 1600, dpi_y: 1600, min_dpi: 100, max_dpi: 32000, step_dpi: 50, independent_xy: true, stages: [400, 800, 1600, 2400, 3200], active_stage: 2, report_rate_hz: 1000, supports_lod: true, lod: "Medium" },
      onboard: {
        info: { writable: true, active_profile: 1, button_count: 5, macros_supported: true },
        profiles: [1, 2, 3].map((slot) => ({ slot, name: `Profil ${slot}`, report_rate_hz: 1000, default_dpi_idx: 2, dpi_stages: [400, 800, 1600, 2400, 3200], sector_addr: `0x0${slot}00`, from_rom: false, crc_valid: true, buttons: [{ hex: "010001", label: "Clic gauche" }, { hex: "010002", label: "Clic droit" }, { hex: "010003", label: "Clic molette" }, { hex: "010004", label: "Précédent" }, { hex: "010005", label: "Suivant" }] })),
        button_presets: [{ hex: "010001", label: "Clic gauche" }, { hex: "010002", label: "Clic droit" }, { hex: "010003", label: "Clic molette" }, { hex: "010004", label: "Précédent" }, { hex: "010005", label: "Suivant" }, { hex: "9001", label: "Palier DPI suivant" }],
        backups: [],
      },
    },
    {
      info: { id: "logitech:headset", vendor: "Logitech", model: "PRO X 2 LIGHTSPEED", kind: "headset", connection: "wireless", firmware: "14.0.3" },
      status: { connected: true, battery_pct: 41, charging: false, battery_hours: 21 },
      settings: [
        slider("sidetone", "Retour micro", "audio", 20, 0, 100, 5, "%", { help: "Tu t'entends parler dans le casque." }),
        toggle("mic_mute", "Couper le micro", "audio", false),
        choice("auto_off", "Extinction automatique", "power", "30", [["0", "Jamais"], ["15", "15 min"], ["30", "30 min"], ["60", "1 h"]]),
      ],
      specs: [{ label: "Codec", value: "LIGHTSPEED 48 kHz", expert: false, mono: false }],
      equalizer: { frequencies_hz: [80, 240, 750, 2200, 6600], gains_db: [3, 1, 0, 2, 4], presets: [{ id: "flat", name: "Neutre", gains_db: [0, 0, 0, 0, 0] }, { id: "fps", name: "FPS", gains_db: [-2, 0, 2, 5, 4] }, { id: "bass", name: "Basses", gains_db: [6, 3, 0, 0, 1] }, { id: "voice", name: "Voix", gains_db: [-3, 0, 4, 3, 0] }] },
    },
    {
      info: { id: "asus_wmi_cooling:mainboard", vendor: "ASUS", model: "Carte mère ASUS (Q-Fan WMI)", kind: "motherboard", connection: "internal", firmware: null },
      status: connected,
      settings: [],
      specs: [{ label: "Interface BIOS", value: "ASUSManagement WMI active", expert: false, mono: false }],
      curves: {
        is_admin: true,
        available: true,
        message: "Interface BIOS/EC ASUSManagement WMI active.",
        channels: [["CpuFan", "Ventilateur CPU", "CPU_FAN"], ["AioPump", "Pompe AIO", "AIO_PUMP"], ["Cha1", "Châssis 1", "CHA_FAN1"], ["Cha2", "Châssis 2", "CHA_FAN2"]].map(([header, label, short_label], index) => ({ index, header, fan: header.toLowerCase(), label, short_label, is_pump: header === "AioPump", policy: index === 1 ? "Manual" : "Standard", source: index === 1 ? "MaxCpuGpu" : "CpuBios", hysteresis_c: 3, smoothing_secs: index === 1 ? 2 : 0, curve: makeCurve() })),
      },
    },
    {
      info: { id: "superio:mainboard", vendor: "Carte mère", model: "SuperIO NCT6798D", kind: "motherboard", connection: "internal", firmware: "0xD428" },
      status: connected,
      settings: [],
      specs: [{ label: "Puce de contrôle", value: "NCT6798D (0xD428)", expert: true, mono: true }],
      cooling: { overridden: false, fans: [["fan_0", "Châssis 1", 1120], ["fan_1", "CPU", 980], ["fan_2", "Châssis 2", 1054], ["fan_3", "Châssis 3", 0], ["fan_4", "Pompe AIO", 2850], ["fan_5", "Châssis 4", 1210]].map(([id, name, rpm]) => ({ id, name, rpm, min_pct: id === "fan_4" ? 45 : 30, manual_pct: null })) },
    },
    {
      info: { id: "asus:aura", vendor: "ASUS", model: "Aura (carte mère)", kind: "motherboard", connection: "usb", firmware: "AULA3-6K75" },
      status: connected,
      settings: [],
      specs: [{ label: "Contrôleur", value: "AURA LED 0B05:19AF", expert: true, mono: true }],
      lighting: {
        zones: [linear("mb", "Carte mère", 4), linear("argb1", "Connecteur ARGB 1", 60, [1, 120]), linear("argb2", "Connecteur ARGB 2", 30, [1, 120]), linear("argb3", "Connecteur ARGB 3", 16, [1, 120])],
        hardware_effects: ["Statique", "Respiration", "Cycle de couleurs", "Arc-en-ciel"].map((l, i) => HW(`a${i}`, l, ["mb", "argb1", "argb2", "argb3"], [1, 1], [0, 4])),
        max_fps: 60,
        placement: { x: 0.68, y: 0.06, width: 0.26, height: 0.5, rotation_deg: 0 },
      },
    },
    {
      info: { id: "ram:ene", vendor: "G.Skill", model: "Trident Z5 RGB (2 × 16 Go)", kind: "memory", connection: "internal", firmware: null },
      status: connected,
      settings: [],
      specs: [{ label: "Bus", value: "SMBus PIIX4 · 0x70, 0x71", expert: true, mono: true }],
      lighting: { zones: [column("s0", "Barrette 1", 8, 0.25), column("s1", "Barrette 2", 8, 0.75)], hardware_effects: [], max_fps: 15, placement: { x: 0.62, y: 0.62, width: 0.2, height: 0.18, rotation_deg: 0 } },
    },
    // One device per remaining kind, to review their pictures.
    ...(scen === "kinds" ? [["gpu", "AMD Radeon RX 7900 XT"], ["laptop", "PC portable HP OMEN"], ["display", "Écran du PC portable"], ["mousepad", "QcK Prism XL"], ["led_controller", "Ruban LED"], ["cooler", "Commander Core"], ["other", "HyperX Quadcast"]].map(([kind, model]) => ({
      info: { id: `demo:${kind}`, vendor: "Démo", model, kind, connection: "usb", firmware: null }, status: connected, settings: [], specs: [],
    })) : []),
    {
      info: { id: "platform:voice-apo", vendor: "OpenGear", model: "Studio voix", kind: "other", connection: "internal", firmware: null },
      status: connected,
      specs: [{ label: "Statut temps réel", value: "Actif dans audiodg", expert: false, mono: false }],
      settings: [
        choice("voice.apo.target_mic", "Microphone cible (OpenGear APO)", "audio", "mic1", [["none", "Aucun (désactivé)"], ["mic1", "Microphone (PRO X 2 LIGHTSPEED)"], ["mic2", "Microphone (Realtek USB Audio)"]]),
        toggle("voice.apo.mic_test", "Tester mon micro (écoute en direct)", "audio", false),
        toggle("voice.apo.enable", "Activer les filtres vocaux OpenGear", "audio", true),
        choice("voice.apo.preset", "Préréglage vocal", "audio", "broadcaster1", [["broadcaster1", "Broadcaster 1"], ["custom", "Personnalisé"]]),
        slider("voice.apo.gain_db", "Gain micro", "audio", 4, -12, 20, 0.5, "dB"),
        toggle("voice.apo.hpf_enable", "Filtre passe-haut / De-Popper", "audio", true),
        slider("voice.apo.hpf_freq", "Fréquence passe-haut", "audio", 85, 50, 250, 5, "Hz", X),
        toggle("voice.apo.nr_enable", "Réduction de bruit IA", "audio", true),
        { ...choice("voice.apo.nr_model", "Modèle de réduction de bruit", "audio", "deepfilternet3", [["deepfilternet3", "Qualité"], ["rnnoise", "Rapide"]]), help: "Qualité (DeepFilterNet3) enlève mieux le bruit. Rapide (RNNoise) retarde ta voix de 20 ms de moins." },
        slider("voice.apo.nr_strength", "Réduction maximale du bruit", "audio", 30, 0, 40, 1, "dB", X),
        toggle("voice.apo.gate_enable", "Noise Gate / Expander", "audio", true),
        slider("voice.apo.gate_thresh", "Seuil Noise Gate", "audio", -42, -60, 0, 1, "dB", X),
        toggle("voice.apo.veq_enable", "Égaliseur voix (3 bandes)", "audio", true),
        slider("voice.apo.veq_low", "EQ Voix : Graves", "audio", 3, -12, 12, 0.5, "dB"),
        slider("voice.apo.veq_mid", "EQ Voix : Médiums", "audio", -1, -12, 12, 0.5, "dB"),
        slider("voice.apo.veq_high", "EQ Voix : Aigus", "audio", 4, -12, 12, 0.5, "dB"),
        toggle("voice.apo.deesser_enable", "De-Esser", "audio", true, X),
        slider("voice.apo.deesser_thresh", "Seuil De-Esser", "audio", -22, -40, 0, 1, "dB", X),
        toggle("voice.apo.comp_enable", "Compresseur", "audio", true, X),
        slider("voice.apo.comp_thresh", "Seuil Compresseur", "audio", -18, -40, 0, 1, "dB", X),
        slider("voice.apo.comp_ratio", "Ratio Compresseur", "audio", 3.5, 1, 10, 0.5, ":1", X),
        slider("voice.apo.limiter_boost", "Boost Limiteur", "audio", 2, 0, 12, 0.5, "dB", X),
      ],
    },
  ];

  const usb = (vendor, product, n) => Array.from({ length: n }, (_, i) => ({ vendor, product, vid_pid: "1B1C:2B0A", interface: String(i), usage_page: "0xFF42", usage: "0x0001", driver_supported: i === 0, status: i === 0 ? "Piloté" : "Ignoré" }));
  const ok = (id, label, detail) => ({ id, label, status: "ok", detail, action: null });
  const CHECKS = [
    ok("devices", "Appareils compatibles", `${MOCK_DEVICES.length} appareil(s) piloté(s).`),
    { id: "admin", label: "Droits administrateur", status: "warn", detail: "OpenGear tourne en mode standard : certains capteurs restent verrouillés.", action: { cmd: "relaunch_admin", label: "Relancer en administrateur" } },
    ok("pawnio", "Pilote matériel PawnIO", "Service actif, module chargé."),
    ok("superio", "Contrôle direct des ventilateurs", "NCT6798D détecté."),
    { id: "conflict", label: "Logiciels constructeur", status: "error", detail: "iCUE est ouvert et se dispute le clavier avec OpenGear.", action: { cmd: "close_vendor", label: "Fermer iCUE" } },
    ok("smbus", "Bus SMBus (RAM)", "Verrou partagé pris, deux barrettes reconnues."),
    ok("hook", "Moteur de touches", "Actif, aucune latence anormale."),
    ok("audio", "Pilote audio de Studio voix", "Actif dans audiodg."),
    ok("config", "Fichier de profils", "Lu et valide."),
    ok("autostart", "Démarrage avec Windows", "Désactivé par ton choix."),
    ok("webview", "Moteur d'affichage", "WebView2 131.0."),
  ];
  // Labels and parameters of `opengear_core::EffectKind` (p = primary, s = secondary, v = speed, r = reverse).
  const effect = [["Static", "Statique", "p"], ["PerKey", "Couleur par touche", "p"], ["RainbowWave", "Vague arc-en-ciel", "vr"], ["SpiralRainbow", "Spirale arc-en-ciel", "vr"], ["SpectrumCycle", "Cycle de couleurs", "v"], ["Breathing", "Respiration", "psv"], ["ColorWave", "Vague bicolore", "psvr"], ["Visor", "Balayage", "psv"], ["Rain", "Pluie", "psv"], ["Gradient", "Dégradé", "psr"], ["Ambilight", "Couleurs de l'écran", ""], ["ReactiveTyping", "Onde à la frappe", "psv"], ["AudioVisualizer", "Rythme du son", "ps"], ["Thermal", "Température", ""], ["Off", "Éteint", ""]];

  const STATE = {
    static_info: { manufacturer: "ASUS", model: "ROG STRIX B650E", motherboard: "ROG STRIX B650E-F", bios_version: "3057", cpu_name: "AMD Ryzen 7 7800X3D", gpu_name: "AMD Radeon RX 7900 XT" },
    app_version: "0.5.0",
    ui: { mode, language: lang, onboarding_done: scen !== "wizard", can_undo: false, undo_label: null },
    presets: [
      { id: "silent", label: "Silencieux", description: "Ventilateurs en profil silencieux, éclairage doux et tamisé, plan d'alimentation équilibré." },
      { id: "gaming", label: "Jeu", description: "Ventilateurs en profil turbo, éclairage arc-en-ciel, plan d'alimentation hautes performances." },
      { id: "office", label: "Bureau", description: "Ventilateurs en profil standard, éclairage blanc statique, plan d'alimentation équilibré." },
      { id: "lights_off", label: "Tout éteint", description: "Coupe l'éclairage de tous les appareils sans toucher aux ventilateurs." },
    ],
    system_prefs: { autostart: false, minimize_to_tray: true, auto_profile_switch: true, lights_off_on_lock: true, idle_lights_off_min: 15, battery_alerts: true, openrgb_server: true, openrgb_clients: 1, visible_apps: ["cs2.exe", "valorant.exe", "discord.exe", "chrome.exe", "spotify.exe"], foreground_app: "chrome.exe", chatter_blocked: 12, mouse_dblclick_blocked: 3, is_admin: true, pawnio_ready: true, fan_calibration_active: null },
    firmware_inventory: scen === "empty" ? [] : [["CORSAIR K70 RGB TKL", "Corsair", "1.8.25"], ["PRO X SUPERLIGHT 2", "Logitech", "32.1.14"], ["PRO X 2 LIGHTSPEED", "Logitech", "14.0.3"], ["Aura (carte mère)", "ASUS", "AULA3-6K75"]].map(([device, vendor, version]) => ({ device, vendor, version, status: "Pilote natif OpenGear" })),
    local_assets: { blue_voice_presets: ["a", "b"] },
    telemetry: { cpu_usage_pct: 14, ram_used_gb: 11.4, ram_total_gb: 31.7, ram_usage_pct: 36, gpu: { available: true, temp_c: 44, power_watts: 38, activity_pct: 8 }, sensors: { available: true, source: "PawnIO + ADL2", cpu_temp_c: 48, motherboard_temp_c: 34, nvme_temp_c: 39, aio_pump_rpm: 2850, fans: [{ name: "CPU", rpm: 980 }, { name: "Châssis 1", rpm: 1120 }, { name: "Châssis 2", rpm: 1054 }] }, audio: { available: true, output_volume_pct: 25, output_muted: false, mic_available: true, mic_volume_pct: 80, mic_muted: false } },
    config: { active_profile: "Default", profiles: ["Default", "Gaming", "Travail", "Montage", "Nuit"], device_placements: {}, fan_calibrations: { "superio:mainboard::fan_0": { min_spinning_pct: 30, zero_rpm_supported: false, max_rpm: 1850, samples: [[30, 520], [50, 910], [80, 1480], [100, 1850]] } }, profile: {
      name: "Default", enable_rgb: true, win_lock: false,
      bindings: { ESC: { type: "Remap", target: "F13" }, CAPSLOCK: { type: "TapHold", tap_key: "ESC", hold_key: "LCTRL", threshold_ms: 200 }, F9: { type: "Text", text: "gg wp" }, F10: { type: "Macro", name: "Copier", mode: "once", steps: [["LCTRL", true], ["C", true], ["C", false], ["LCTRL", false]].map(([key, down]) => ({ key, down, delay_ms: 12 })) }, RWIN: { type: "Disable" }, MENU: { type: "LayerHold", layer: "fn" } },
      mouse_bindings: { Back: { type: "Remap", target: "F13" } }, layers: {}, mouse_layers: {},
      socd: { enabled: true, pairs: [1, 2], blocked_apps: ["cs2.exe"] }, key_chatter_ms: 0, mouse_debounce_ms: 0, linked_apps: ["valorant.exe"], device_lighting: { "corsair:k70": { enabled: true, mode: null, zones: {}, zone_led_counts: {} } }, fan_rules: {},
      rgb_layers: [{ name: "Calque 1", enabled: true, blend: "Add", opacity: 0.85, key_filter: [], effect: { kind: "ReactiveTyping", primary: "#FF3D63", secondary: "#00D4FF", speed: 1.2, brightness: 1, reverse: false } }],
      rgb: { kind: "RainbowWave", primary: "#00D4FF", secondary: "#9B3CFF", speed: 1, brightness: 0.9, reverse: false, per_key: {} },
    } },
    input_running: true,
    bindable_keys: [...KEYS.map((k) => k.id), "F13", "F14"],
    bindable_mouse_buttons: [{ id: "Middle", label: "Clic molette (M3)" }, { id: "Back", label: "Précédent (M4)" }, { id: "Forward", label: "Suivant (M5)" }, { id: "WheelUp", label: "Molette vers le haut" }, { id: "WheelDown", label: "Molette vers le bas" }],
    bindable_mouse_targets: [{ id: "MouseLeft", label: "Clic gauche (M1)" }, { id: "VolumeUp", label: "Volume +" }],
    keyboard: scen === "empty" ? { keys: [], os_layout: {}, form_factors: [] } : { width: 18.25, height: 6.5, standard: "iso", device_name: qs.get("kb") === "generic" ? null : "CORSAIR K70 RGB TKL", form_factor: "tkl", form_factor_auto: true, standard_auto: true, os_layout: { top_row: "AZERTY", lang_id: "040C" }, form_factors: [{ id: "tkl", label: "TKL" }], keys: KEYS },
    effects: effect.map(([id, label, p]) => ({ id, label, params: { primary: p.includes("p"), secondary: p.includes("s"), speed: p.includes("v"), reverse: p.includes("r"), brightness: id !== "Off", sideways: ["RainbowWave", "SpiralRainbow", "ColorWave", "Visor", "Gradient", "AudioVisualizer"].includes(id) } })),
    blend_modes: [{ id: "Normal", label: "Normal" }, { id: "Add", label: "Addition" }],
    sensor_kinds: [{ id: "Cpu", label: "Processeur" }, { id: "GpuEdge", label: "GPU cœur" }],
    power_plans: [{ guid: "1", name: "Usage normal", active: true }, { guid: "2", name: "Performances élevées", active: false }, { guid: "3", name: "Économie d'énergie", active: false }],
    devices: scen === "empty" ? [] : [...usb("Corsair", "K70 RGB TKL", 5), ...usb("Logitech", "USB Receiver", 6), ...usb("ASUS", "AURA LED Controller", 2)],
    device_list: MOCK_DEVICES,
    experimental_drivers: [["razer", "Razer"], ["steelseries", "SteelSeries"], ["hyperx", "HyperX"], ["openrgb", "OpenRGB (client)"]].map(([name, label]) => ({ name, label, enabled: false })),
  };

  const profileInfo = (name, extra = {}) => ({ name, linked_apps: [], effect: "Statique", primary: "#00D4FF", keys: 0, mouse_buttons: 0, fan_rules: 0, socd: false, ...extra });
  STATE.config.profiles_info = [
    profileInfo("Default", { linked_apps: ["valorant.exe"], effect: "Vague arc-en-ciel", keys: 6, mouse_buttons: 1, socd: true }),
    profileInfo("Gaming", { linked_apps: ["cs2.exe"], effect: "Onde à la frappe", keys: 3, fan_rules: 5 }),
    profileInfo("Travail"), profileInfo("Montage", { keys: 14 }), profileInfo("Nuit", { effect: "Éteint" }),
  ];
  const syncNames = () => { STATE.config.profiles = STATE.config.profiles_info.map((x) => x.name); };

  // Enough of the backend to see a control change under the finger.
  const HANDLERS = {
    create_profile(p) {
      const from = STATE.config.profiles_info.find((x) => x.name === (p.from || STATE.config.active_profile));
      STATE.config.profiles_info.push({ ...from, name: p.name, linked_apps: p.apps || [] });
      if (p.activate !== false) STATE.config.active_profile = p.name;
      syncNames();
    },
    rename_profile(p) {
      STATE.config.profiles_info.find((x) => x.name === p.name).name = p.new_name;
      if (STATE.config.active_profile === p.name) STATE.config.active_profile = p.new_name;
      syncNames();
    },
    delete_profile(p) {
      STATE.config.profiles_info = STATE.config.profiles_info.filter((x) => x.name !== p.name);
      syncNames();
      if (STATE.config.active_profile === p.name) STATE.config.active_profile = STATE.config.profiles[0];
    },
    profile_set_linked_apps(p) {
      STATE.config.profiles_info.forEach((x) => { x.linked_apps = x.name === p.profile ? p.apps : x.linked_apps.filter((a) => !p.apps.includes(a)); });
    },
    set_rgb_layers(p) { STATE.config.profile.rgb_layers = p.layers; },
    input_set_esports(p) { if (p.blocked_apps) STATE.config.profile.socd.blocked_apps = p.blocked_apps; },
    input_set_binding(p) {
      const kinds = { remap: { type: "Remap", target: p.target }, disable: { type: "Disable" }, text: { type: "Text", text: p.text }, tap_hold: { type: "TapHold", tap_key: p.tap, hold_key: p.hold, threshold_ms: p.tap_ms }, macro: { type: "Macro", name: p.name, mode: p.mode, steps: p.steps }, layer_hold: { type: "LayerHold", layer: p.layer }, layer_toggle: { type: "LayerToggle", layer: p.layer } };
      STATE.config.profile.bindings[p.key] = kinds[p.kind];
    },
    input_remove_binding(p) { delete STATE.config.profile.bindings[p.key]; },
    device_fan_rule_set(p) {
      const key = `${p.device}::${p.fan}`;
      if (p.mode === "auto") delete STATE.config.profile.fan_rules[key]; else STATE.config.profile.fan_rules[key] = { ...p };
    },
    set_ui_prefs(p) {
      if (p.ui_mode) STATE.ui.mode = p.ui_mode;
      if (p.language) STATE.ui.language = p.language;
      if (p.onboarding_done !== undefined) STATE.ui.onboarding_done = !!p.onboarding_done;
    },
    device_set(p) {
      const d = MOCK_DEVICES.find((x) => x.info.id === p.device);
      const s = d && d.settings.find((x) => x.id === p.setting);
      if (s) s.value = p.value;
    },
    set_rgb_config(p) { Object.assign(STATE.config.profile.rgb, p); },
    sys_set_prefs(p) { Object.assign(STATE.system_prefs, p); },
    lighting_set_placement({ device_id, ...pl }) { STATE.config.device_placements[device_id] = { ...STATE.config.device_placements[device_id], ...pl }; },
    lighting_set_device(p) {
      const map = STATE.config.profile.device_lighting;
      const c = (map[p.device_id] = map[p.device_id] || { enabled: true, mode: null, zones: {}, zone_led_counts: {} });
      if (p.enabled !== undefined) c.enabled = p.enabled;
      if (p.zone_id) c.zones[p.zone_id] = p.override;
      else if (p.override) c.mode = p.override;
    },
    switch_profile(p) { STATE.config.active_profile = p.name; },
    scene_save(p) {
      const words = { lighting: "Éclairage", fans: "Ventilation", sound: "Son", power: "Alimentation" };
      const scene = { id: `scene:${p.name}`, label: p.name, description: p.parts.map((x) => words[x]).join(" · "), parts: p.parts, custom: true };
      const i = STATE.presets.findIndex((x) => x.id === scene.id);
      if (i < 0) STATE.presets.push(scene); else STATE.presets[i] = scene;
    },
    scene_rename(p) { Object.assign(STATE.presets.find((x) => x.label === p.name && x.custom), { id: `scene:${p.new_name}`, label: p.new_name }); },
    scene_delete(p) { STATE.presets = STATE.presets.filter((x) => !(x.custom && x.label === p.name)); },
    profile_set_power_plan(p) { STATE.config.profiles_info.find((x) => x.name === p.profile).power_plan = p.guid; },
    device_fan_rename(p) {
      const d = STATE.device_list.find((x) => x.info.id === p.device);
      const live = (STATE.telemetry.device_fans || {})[p.device];
      [...((d.cooling || {}).fans || []), ...((live || {}).fans || [])].filter((f) => f.id === p.fan).forEach((f) => {
        f.default_name = f.default_name || f.name;
        f.name = p.name || f.default_name;
      });
      ((d.curves || {}).channels || []).filter((c) => c.fan === p.fan).forEach((c) => {
        c.default_name = c.default_name || c.label;
        c.label = p.name || c.default_name;
      });
    },
  };

  // Undo and redo, with whole snapshots.
  const UNDOABLE = { create_profile: "Création de profil", rename_profile: "Nom du profil", delete_profile: "Suppression de profil", switch_profile: "Changement de profil", scene_save: "Enregistrement d'une ambiance", scene_rename: "Nom d'une ambiance", scene_delete: "Suppression d'une ambiance", apply_preset: "Ambiance", device_fan_rename: "Nom d'un ventilateur", profile_set_power_plan: "Alimentation du profil", set_rgb_config: "Réglage de l'éclairage" };
  const past = [], future = [];
  const snapshot = (label) => ({ label, data: JSON.stringify([STATE.config, STATE.presets, STATE.device_list]) });
  const history = (from, to, word) => {
    const e = from.pop();
    if (!e) return;
    to.push(snapshot(e.label));
    [STATE.config, STATE.presets, STATE.device_list] = JSON.parse(e.data);
    STATE.last_action_msg = `${word} : ${e.label}`;
  };
  HANDLERS.undo_last = () => history(past, future, "Annulé");
  HANDLERS.redo_last = () => history(future, past, "Rétabli");
  const syncHistory = () => {
    const top = (l) => (l.length ? l[l.length - 1].label : null);
    Object.assign(STATE.ui, { can_undo: !!past.length, undo_label: top(past), can_redo: !!future.length, redo_label: top(future) });
  };

  // Someone talking now and then.
  let meter = null;
  const speak = () => {
    const talking = Math.sin(Date.now() / 1700) > -0.3;
    const rms = talking ? -19 + 6 * Math.random() - 4 * Math.random() : -72 + 4 * Math.random();
    if (window.__ogMicLevel) window.__ogMicLevel(Math.min(-1, rms + 9), rms);
  };
  HANDLERS.mic_meter = (p) => { clearInterval(meter); meter = p.on ? setInterval(speak, 50) : null; };

  // Guided microphone calibration: `?cal=bad` for a poor microphone, `?cal=error` for a failure.
  const calMode = new URLSearchParams(location.search).get("cal");
  const tone = (hz) => {
    const pcm = Int16Array.from({ length: 48000 }, (_, i) => 6000 * Math.sin((i * hz * 2 * Math.PI) / 48000));
    return { sample_rate: 48000, pcm16: btoa(Array.from(new Uint8Array(pcm.buffer), (b) => String.fromCharCode(b)).join("")) };
  };
  const calibrate = ({ phase }) => {
    if (phase === "noise") return { noise: {} };
    if (phase === "voice") return { state: STATE, clip: tone(220), summary: { issues: calMode === "bad" ? ["clipping", "noisy_room"] : [], noise_peak_db: -48, loudness_lufs: -31.2, snr_db: 34, background_db: -61, gain_db: 13, gate_thresh_db: -32, nr_strength_db: 24, deesser_thresh_db: -21, comp_thresh_db: -19, comp_ratio: 3, veq_low_db: 1.5, veq_mid_db: -0.5, veq_high_db: 3 } };
    if (phase === "verify") return { clip: tone(440), processed: calMode !== "bad", loudness_lufs: -19.4, background_db: -83, target_lufs: -18 };
    return STATE;
  };

  // A live PC: the values move, as on the real one.
  setInterval(() => {
    if (!window.__ogTelemetry || scen === "empty" || scen === "error") return;
    const tel = STATE.telemetry;
    const drift = (v, by, lo, hi) => Math.min(hi, Math.max(lo, v + (Math.random() - 0.5) * by));
    tel.cpu_usage_pct = drift(tel.cpu_usage_pct, 9, 4, 60);
    tel.ram_usage_pct = drift(tel.ram_usage_pct, 0.6, 33, 40);
    if (tel.gpu) tel.gpu.temp_c = drift(tel.gpu.temp_c, 2, 40, 62);
    if (tel.sensors && tel.sensors.cpu_temp_c != null) tel.sensors.cpu_temp_c = drift(tel.sensors.cpu_temp_c, 3, 42, 70);
    window.__ogTelemetry(tel);
  }, 500);

  window.__mockCalls = [];
  window.ipc = {
    postMessage(raw) {
      const { id, cmd, payload } = JSON.parse(raw);
      window.__mockCalls.push([cmd, payload]);
      setTimeout(() => {
        const reply = (data) => window.__ogReply(id, { ok: true, data });
        if (scen === "error" && cmd === "get_state") {
          window.__ogReply(id, { ok: false, error: "Pont IPC indisponible (simulation erreur)" });
        } else if (cmd === "get_diagnostics") {
          reply({ checks: scen === "empty" ? [{ id: "devices", label: "Appareils compatibles", status: "warn", detail: "Aucun appareil compatible détecté. Vérifie les branchements et ferme iCUE / G HUB / Armoury Crate." }] : CHECKS });
        } else if (cmd === "device_list_backups") {
          reply({ backups: scen === "empty" ? [] : Array.from({ length: 14 }, (_, i) => ({ created_ms: 1765000000000 + i * 86400000, device_id: "logitech:prox", device_model: "PRO X SUPERLIGHT 2", tag: ["profil", "macro", "repertoire"][i % 3], sector_hex: `0x0${(i % 3) + 1}00`, size: 255, file: `b${i}.bin` })) });
        } else if (cmd === "voice_calibrate_step") {
          if (calMode === "error" && payload.phase === "voice") window.__ogReply(id, { ok: false, error: "Aucune voix entendue. Vérifie que ton micro n'est pas coupé et parle à volume normal." });
          else setTimeout(() => reply(calibrate(payload)), payload.phase === "cancel" ? 0 : 700);
        } else if (cmd === "input_socd_live") {
          reply({ engine_running: true, left: false, right: true, forward: false, back: false });
        } else if (cmd === "installed_games") {
          reply({ games: scen === "empty" ? [] : [["Counter-Strike 2", "Steam", "cs2.exe"], ["ELDEN RING", "Steam", "eldenring.exe"], ["Hogwarts Legacy", "Steam", "hogwartslegacy.exe"], ["League of Legends", "Riot Games", "league of legends.exe"], ["Palworld", "Steam", "palworld-win64-shipping.exe"], ["Subnautica", "Epic Games", "subnautica.exe"], ["The Witcher 3: Wild Hunt", "Steam", "witcher3.exe"], ["VALORANT", "Riot Games", "valorant-win64-shipping.exe"]].map(([name, store, exe]) => ({ name, store, exe })) });
        } else {
          delete STATE.last_action_msg;
          if (UNDOABLE[cmd]) { past.push(snapshot(UNDOABLE[cmd])); future.length = 0; }
          if (HANDLERS[cmd]) HANDLERS[cmd](payload || {});
          syncHistory();
          reply(cmd === "mic_meter" ? {} : STATE);
        }
      }, 20);
    },
  };
})();

// Visits every screen and lists the areas that scroll, overflow sideways or fail to draw:
// run `await measure()` in the console at each window size to review (minimum 1120x720).
window.measure = async () => {
  const out = [];
  const wait = (ms = 60) => new Promise((r) => setTimeout(r, ms));
  const snap = (name) => {
    const m = document.getElementById("main-content");
    const over = [];
    [m, ...m.querySelectorAll("*")].forEach((e) => {
      const cs = getComputedStyle(e);
      if (/(auto|scroll)/.test(cs.overflowY) && e.scrollHeight - e.clientHeight > 2) over.push(`${e.dataset.scroll || e.className || e.id}:${(e.scrollHeight / e.clientHeight).toFixed(2)}`);
      if (e.scrollWidth - e.clientWidth > 2 && /panel|page-body|card|set-row|page-header/.test(e.className)) over.push(`H!${String(e.className).slice(0, 30)}:${e.scrollWidth - e.clientWidth}px`);
    });
    if (m.scrollHeight - m.clientHeight > 2) over.push(`MAIN:${m.scrollHeight}/${m.clientHeight}`);
    if (/n'a pas pu s'afficher/.test(m.textContent)) over.push("RENDER ERROR " + m.textContent.trim().slice(0, 200));
    out.push(`${name} → ${over.join(" | ") || "ok"}`);
  };
  const each = async (sel, prefix, next) => {
    const n = document.querySelectorAll(sel).length;
    if (!n) return next ? next(prefix) : snap(prefix);
    for (let i = 0; i < n; i++) {
      const b = document.querySelectorAll(sel)[i];
      if (!b) continue;
      const label = b.querySelector(".m-name") ? b.querySelector(".m-name").textContent : b.textContent.trim().slice(0, 24);
      b.click(); await wait();
      if (next) await next(`${prefix} / ${label}`); else snap(`${prefix} / ${label}`);
    }
  };
  const M = "#main-content ";
  await each(".nav-item", "", (a) => each(M + ".subtab", a, (b) => each(M + ".m-item", b, (c) => each(M + ".pane-tab", c))));
  return out.join("\n");
};

// Collects every text shown on every screen. Run once per language and compare:
// what appears in both is untranslated (or a proper name).
window.allTexts = async () => {
  const found = new Set();
  const scan = () => document.querySelectorAll("#main-content, .sidebar, .status-bar").forEach((root) => {
    const w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    let n;
    while ((n = w.nextNode())) { const s = n.nodeValue.trim(); if (/[a-z]{3}/i.test(s) && !n.parentElement.closest(".kb-key")) found.add(s); }
    root.querySelectorAll("[title],[aria-label],[placeholder]").forEach((e) => ["title", "aria-label", "placeholder"].forEach((a) => { const s = e.getAttribute(a); if (s && !e.closest(".kb-key")) found.add(s); }));
  });
  const obs = new MutationObserver(scan);
  obs.observe(document.getElementById("main-content"), { childList: true });
  await measure();
  for (const tab of ["keys", "mouse"]) {
    document.querySelector('.nav-item[data-tab="input"]').click();
    document.querySelector(`.subtab[data-id="${tab}"]`).click();
    for (const id of ["remap", "taphold", "text", "macro", "layer"]) { const b = document.querySelector(`[data-act="key-action-tab"][data-val="${id}"]`); if (b) { b.click(); await new Promise((r) => setTimeout(r, 30)); } }
  }
  obs.disconnect();
  return [...found];
};
