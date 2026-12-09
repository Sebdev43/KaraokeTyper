import type { Dict } from "./fr";

/**
 * English catalogue. Typed as `Dict`, so TypeScript refuses a missing key, an
 * extra one, or a function whose parameters drifted from the French original.
 */
/** Size in MB for display: "850 MB", "1.6 GB". */
const formatSize = (mb: number) =>
  mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${Math.round(mb)} MB`;

export const en: Dict = {
  common: {
    cancel: "Cancel",
    delete: "Delete",
    error: "Error",
    success: "Done",
    install: "Install",
    installing: "Installing…",
    retry: "Retry",
    test: "Test",
  },
  window: {
    saveAndClose: "Save and close",
    sectionsNav: "Settings sections",
  },
  nav: {
    interface: "Interface",
    audio: "Audio",
    shortcut: "Shortcut",
    stt: "Recognition",
    performance: "Performance",
    models: "Models",
    system: "System",
    terminal: "Terminal",
    sounds: "Sounds",
    unload: "Unloading",
    ollama: "Ollama",
    history: "History",
    about: "About",
  },
  save: {
    saving: "Saving…",
    savingAndLoading: (model: string) => `Saving, then loading ${model} (a few seconds)…`,
    savedAndLoaded: (model: string) => `Saved, ${model} loaded.`,
    saved: "Settings saved.",
    failed: (reason: string) => `Error: ${reason}`,
  },
  uiLanguage: {
    title: "Interface language",
    label: "Language of the windows and the tray",
    help: "Separate from the dictation language, set under “Speech recognition”. The change shows at once and is kept when you save.",
    french: "Français (French)",
    english: "English",
  },
  audio: {
    title: "Audio input",
    microphone: "Microphone",
    placeholder: "Pick a microphone",
    refresh: "Refresh the microphone list",
  },
  shortcut: {
    title: "Keyboard shortcut",
    key: "Recording key",
    capturing: "Press a key or a mouse button…",
    unset: "Not set",
    change: "Change",
    hintCapturing: "Waiting for a key or a mouse button (Mouse4, Mouse5…). Esc to cancel.",
    hintIdle: "Click Change, then press the combination you want.",
    mouseLinuxOnly:
      "A mouse button only starts recording on Linux; elsewhere, pick a keyboard key.",
    activationMode: "Activation mode",
    hold: "Hold",
    holdHelp: "Records while the key is held; release to transcribe.",
    toggle: "Toggle",
    toggleHelp: "One press starts recording, the next one stops it.",
    holdOrToggle: "Hold or toggle",
    holdOrToggleHelp:
      "Long press: records while the key is down. Short press: records until the next press.",
    holdThreshold: (ms: number) => `Hold threshold (${ms} ms)`,
    holdThresholdHelp: (defaultMs: number) =>
      `Released before this delay, the press is a toggle; after it, a hold (${defaultMs} ms by default).`,
  },
  stt: {
    title: "Speech recognition",
    backend: "STT engine (self-hosted)",
    backendWhisper: "Whisper · general purpose, 99 languages",
    backendParakeet: "Parakeet V3 · FR + 24 EU languages, very accurate (recommended)",
    backendCanary:
      "Canary · FR/EN/DE/ES (180M Flash) or 25 EU languages (1B v2), pick the language",
    backendSenseVoice: "SenseVoice · multilingual (FR/EN/ES/DE), coming soon",
    backendMoonshine: "Moonshine · ultra light (EN), coming soon",
    backendHelp:
      "100% local. Parakeet V3 auto-detects the language within its set of 25. Whisper and Canary take an explicit one; on “auto”, Canary uses the interface language.",
    activeModel: "Active model",
    comingSoonSuffix: " (coming soon)",
    notInstalledSuffix: " (not installed)",
    modelMissing: (model: string) =>
      `Model "${model}" is not installed. Download it under "Models" below.`,
    orphansHint: (count: number, sizeMb: number) =>
      count === 1
        ? `An old model file still takes up ${sizeMb} MB: the “Unused files” box under “Models” below removes it.`
        : `${count} old model files still take up ${sizeMb} MB: the “Unused files” box under “Models” below removes them.`,
    hybrid: "Parakeet for short dictations",
    hybridHelp:
      "Parakeet V3 is far faster than Whisper: it transcribes short dictations, Whisper takes over past the threshold.",
    hybridWhisperOnly: "Only available with Whisper as the primary engine.",
    hybridParakeetMissing:
      'Parakeet V3 is not installed: every dictation goes through Whisper until you download it under "Models" below.',
    hybridThreshold: (seconds: number) => `Switch to Whisper past ${seconds} s`,
    hybridLanguageCapped: (configured: number, capped: number) =>
      `You picked a language, and Parakeet cannot be told one: it detects by itself, and on a ` +
      `long dictation it braids two languages into the same sentence. So the handover to ` +
      `Whisper happens at ${capped}s instead of ${configured}s — Whisper is given the language ` +
      `and holds it. Choose "Automatic detection" to use your ${configured}s.`,
    languageAuto: "Automatic detection",
    spokenLanguage: "Dictation language",
    spokenLanguageHelp:
      "The language of the dictation: Whisper and Canary are told it and keep to it. Parakeet " +
      "detects by itself and cannot be told: naming a language therefore keeps long " +
      "dictations on Whisper. No effect on the language of this window.",
  },
  performance: {
    title: "Performance",
    gpuDetected: "GPU detected",
    noGpu: "No GPU detected",
    detecting: "Detecting...",
    cpuOnly: "CPU only",
    vramSuffix: (amount: string) => ` (${amount} VRAM)`,
    recommendedModel: "Largest Whisper model recommended for your GPU:",
    vramWarning: (model: string, recommended: string) =>
      `Your current model (${model}) may exceed the available VRAM and crash. Try ${recommended}.`,
    currentMode: "Current mode",
    runningNormally: "Running normally",
    gpuActive: "GPU active",
    gpuActiveCuda: "GPU active (CUDA)",
    providerCuda: "CUDA",
    providerCpu: "CPU",
    onnxFallback: {
      no_cuda_build: () => "No CUDA on this platform: Parakeet and Canary run on the CPU.",
      gpu_off: () => "GPU acceleration is off: Parakeet and Canary run on the CPU.",
      no_nvidia: () => "No NVIDIA GPU detected: Parakeet and Canary run on the CPU.",
      runtime_missing: () =>
        "NVIDIA's CUDA libraries are not installed: the app downloads them, Parakeet and Canary run on the CPU meanwhile.",
      provider_unavailable: (detail: string | null) =>
        "CUDA unavailable (CUDA 12 and cuDNN 9 not found?): Parakeet and Canary run on the CPU." +
        (detail ? ` Detail: ${detail}` : ""),
    },
    cudaRuntime: {
      pending: (mb: number) =>
        `NVIDIA CUDA 12 and cuDNN 9 libraries (${formatSize(mb)}) are needed for the GPU. The download starts automatically.`,
      downloading: (done: number, total: number) =>
        `Downloading NVIDIA CUDA libraries: ${formatSize(done)} of ${formatSize(total)}. The GPU takes over when it is done, no restart needed.`,
      failed: (error: string | null) =>
        `The CUDA libraries could not be downloaded${error ? ` (${error})` : ""}. Parakeet and Canary stay on the CPU.`,
      cancelled: "Download cancelled. Parakeet and Canary stay on the CPU.",
      download: (mb: number) => `Download (${formatSize(mb)})`,
      cancel: "Cancel",
      progressLabel: "CUDA libraries download",
    },
    cpuMode: "CPU mode",
    gpuDisabledAfter: (count: number) => `GPU disabled after ${count} failures`,
    gpuFailures: (count: number) => `${count} GPU failure(s) recorded`,
    gpuDisabledHelp: "The GPU will not be used until you reset the counter",
    gpuFailuresHelp: "The GPU is disabled after 3 consecutive failures",
    gpuToggle: "GPU acceleration",
    gpuOn: "GPU used for transcription",
    gpuOff: "CPU used (more compatible)",
    gpuUnavailable:
      "GPU acceleration unavailable. Built without GPU support, or no compatible GPU found.",
    gpuResetTitle: "GPU reset",
  },
  models: {
    title: "Model management",
    intro:
      "Download the speech recognition models. Whisper has used the GGUF format since 1.9.0: a file installed before that is no longer readable.",
    orphansTitle: "Unused files",
    orphansReclaimable: (sizeMb: number) => `${sizeMb} MB reclaimable`,
    orphansHelp:
      "No catalogue model uses these files any more: a previous format, an interrupted download. Nothing is removed without your say-so.",
    deleteFailed: (reason: string) => `Could not delete: ${reason}`,
    installed: "Installed",
    recommended: "Recommended",
    comingSoon: "Coming soon",
    download: "Download",
    downloading: (percent: string) => `Downloading… ${percent}%`,
    confirmTitle: "Download a model",
    confirmBody: (model: string, sizeMb: number) =>
      `Download model ${model} (${sizeMb} MB)?\n\nThis can take several minutes depending on your connection.`,
    downloadFailed: (reason: string) => `Download failed: ${reason}`,
    sizeMb: (sizeMb: number) => `${sizeMb} MB`,
  },
  system: {
    title: "System setup",
    permissions: "System permissions",
    permissionsOk: "System permissions configured",
    permissionsMissing: "Set up the evdev/uinput permissions",
    active: "Active",
    missing: "Missing",
    pushToTalk: "Push-to-talk (evdev)",
    typing: "Text input (uinput)",
    configured: "Configured",
    configurePermissions: "Set up permissions",
    confirmInstallTitle: "KaraokeTyper setup",
    confirmInstallBody:
      "Set up the system permissions?\n\nThis will:\n• Configure evdev for push-to-talk\n• Install xdotool (text input)\n• Install xclip (clipboard for RustDesk/Remmina)\n• May require restarting the application",
    installFailed: (reason: string) => `Installation failed: ${reason}`,
    removeFailed: (reason: string) => `Removal failed: ${reason}`,
    autostartFailed: (reason: string) => `Could not change autostart: ${reason}`,
    pasteMethod: "Paste method",
    pasteMethodHelp: "How text is injected into the focused application",
    pasteDirect: "Direct (wtype/xdotool), recommended on Linux",
    pasteCtrlV: "Ctrl+V (clipboard)",
    pasteCtrlShiftV: "Ctrl+Shift+V (terminals)",
    pasteShiftInsert: "Shift+Insert (tmux, some terminals)",
    pasteNone: "Disabled",
    autostart: "Start at login",
    autostartHelp: "Start KaraokeTyper automatically when you log in",
    autostartOn: "Starts at login",
    autostartOff: "Started manually",
  },
  gnome: {
    title: "Terminal detection",
    intro:
      "GNOME Shell extension for automatic terminal detection. Uses Ctrl+Shift+V in terminals and Ctrl+V elsewhere.",
    active: "Active",
    installedDisabled: "Installed (disabled)",
    pendingLogin: "Enabled — waiting for re-login",
    pendingLoginHelp:
      "GNOME will load the extension at your next login. Meanwhile, fallback detection is used.",
    enabling: "Enabling…",
    notInstalled: "Not installed",
    autoDetection: "Automatic detection active",
    fallbackDetection: "Fallback detection in use",
    installExtension: "Install the extension",
    confirmInstallTitle: "Terminal extension",
    confirmInstallBody:
      "Install the GNOME extension for terminal detection?\n\nIt pastes with Ctrl+Shift+V in terminals automatically.",
    confirmRemoveTitle: "Remove the extension",
    confirmRemoveBody: "Remove the terminal detection extension?",
    enable: "Enable",
    reasons: {
      out_of_date: "Your GNOME version refuses this version of the extension. Update KaraokeTyper.",
      user_extensions_disabled:
        "Extensions are turned off in GNOME. Turn them back on in the Extensions app (switch at the top).",
      error: "GNOME could not load the extension. Click Enable to try again.",
      disabled: "Extension disabled. Click Enable.",
    },
  },
  sounds: {
    title: "Application sounds",
    notifications: "Sound notifications",
    notificationsHelp: "Play a sound at the start and end of a recording",
    mute: "Mute",
    unmute: "Unmute",
    volume: (percent: number) => `Volume (${percent}%)`,
  },
  unload: {
    title: "Model unloading",
    label: "Unload after inactivity",
    help: "Free memory by unloading the STT model after a period of inactivity. It reloads automatically.",
    never: "Never",
    min5: "After 5 minutes",
    min15: "After 15 minutes",
    hour1: "After 1 hour",
  },
  ollama: {
    title: "Ollama integration",
    correction: "Text correction",
    correctionHelp: "Use a local LLM to fix grammar and spelling after transcription",
    serverUrl: "Server URL",
    model: "Model",
    connected: "Connected",
    disconnected: "Disconnected",
    ready: (model: string) => `${model} ready`,
    unreachable: "Ollama unreachable",
  },
  about: {
    title: "About",
    tagline: (platform: string) => `Offline voice dictation for ${platform}`,
  },
  updates: {
    title: "Updates",
    subtitle: "Look for a new version on GitHub",
    check: "Check",
    checking: "Checking…",
    upToDate: "✓ You are up to date.",
    error: (reason: string) => `Error: ${reason}`,
    installing: "Installing… (a password prompt may appear for .deb installations)",
    availableSuffix: (current: string) => ` available (current: v${current})`,
    installAndRestart: "Install and restart",
    openGithub: "Open the GitHub page",
  },
  main: {
    pressToStart: "Press Ctrl+Space to begin",
    ready: "Ready! Press Ctrl+Space to dictate",
    pressToDictate: "Press Ctrl+Space to dictate",
    listening: "Listening...",
    transcribing: "Transcribing...",
    statusRecording: "Recording",
    statusProcessing: "Processing",
    statusIdle: "Ready",
    statusUnknown: "Unknown",
    stop: "Stop",
    record: "Record",
    lastTranscription: "Last transcription:",
  },
  history: {
    title: "Dictation history",
    keep: "Keep the latest dictations",
    keepHelp:
      "The last 50 texts stay on this machine, so a dictation whose typing failed can be recovered. Turning this off erases the history.",
    empty: "No dictation recorded yet.",
    copy: "Copy to clipboard",
    delete: "Delete this dictation",
    clearAll: "Clear all",
    clearConfirm: "Clear the whole dictation history? This cannot be undone.",
    disableConfirm: "Turning the history off erases the dictations kept so far. Continue?",
    copied: "Copied to clipboard.",
    deleted: "Dictation deleted.",
    cleared: "History cleared.",
    enabledNow: "History turned on.",
    disabledNow: "History turned off and erased.",
    failed: (reason: string) => `Error: ${reason}`,
  },
  footer: {
    engine: (engine: string, model: string, device: string) => `${engine} (${model}) on ${device}`,
    gpu: "GPU",
    cpu: "CPU",
    latency: (ms: number) => `last dictation typed ${ms} ms after release`,
    noLatency: "no dictation measured since start",
  },
  overlay: {
    ready: "Ready",
    starting: "Starting mic…",
    listening: "Listening…",
    done: "Text typed",
    cancelled: "Dictation cancelled",
    cancel: "Cancel dictation (Esc)",
    processing: "Transcribing…",
    transcribingWith: (engine: string) => `Transcribing · ${engine}`,
    errors: {
      no_audio: "No sound recorded — check the selected mic",
      mic_failed: "The mic did not start — check Settings → Audio",
      model_missing: "Model missing — download it in Settings → Models",
      timeout: "Transcription took too long and was dropped — try again",
      transcription_failed: "Transcription failed — try again",
      typing_failed: "Text not typed — recover it in Settings → History",
    },
    noSound: "No sound — check the mic",
    listeningBackup: "Listening · backup mic",
    backupMic: (wanted: string, using: string) =>
      `Chosen mic missing (${wanted}): dictating with ${using}`,
  },
};
