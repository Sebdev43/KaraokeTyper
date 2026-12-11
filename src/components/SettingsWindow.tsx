import { getVersion } from "@tauri-apps/api/app";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { confirm, message } from "@tauri-apps/plugin-dialog";
import { platform } from "@tauri-apps/plugin-os";
import { relaunch } from "@tauri-apps/plugin-process";
import {
  Brain,
  Clock,
  Cpu,
  Download,
  History as HistoryIcon,
  Info,
  Keyboard,
  Languages,
  Mic,
  Monitor,
  RefreshCw,
  Settings,
  SpellCheck,
  Volume2,
  VolumeX,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  type AppConfig,
  commands,
  type DownloadProgress,
  type GnomeExtensionReason,
  type OnnxAccelStatus,
  type OrphanedModel,
  type RuntimeStatus,
  type ShortcutActivation,
  type UiLanguage,
} from "@/bindings";
import { HistorySection } from "@/components/HistorySection";
import { UpdateChecker } from "@/components/UpdateChecker";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Progress } from "@/components/ui/progress";
import { ScrollArea } from "@/components/ui/scroll-area";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Separator } from "@/components/ui/separator";
import { Slider } from "@/components/ui/slider";
import { Switch } from "@/components/ui/switch";
import { type Dict, toLanguageCode, translations, useI18nStore, useT } from "@/i18n";
import { cn } from "@/lib/utils";
import { useSettingsStore, useSystemStore } from "@/stores";

// Read at call time: the OS setting can change while the window stays open.
const prefersReducedMotion = () =>
  typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/** Bounds and default of the hold-or-toggle threshold, mirrored by the backend clamp. */
const HOLD_THRESHOLD = { min: 100, max: 1000, step: 50, default: 300 } as const;

/**
 * Longest dictation Parakeet is trusted with once a language is named, mirroring
 * `PARAKEET_LANGUAGE_SAFE_SECS` in `src-tauri/src/stt/hybrid.rs`.
 *
 * The backend applies the cap; this copy only exists so the screen can say so instead
 * of showing a handover value that is not the one being used.
 */
const PARAKEET_LANGUAGE_SAFE_SECS = 20;

const clampHoldThreshold = (ms: number) =>
  Math.min(HOLD_THRESHOLD.max, Math.max(HOLD_THRESHOLD.min, Math.round(ms)));

/** One entry per `ShortcutActivation` variant: TypeScript refuses a missing one. */
const activationModes = (t: Dict): Record<ShortcutActivation, { label: string; help: string }> => ({
  Hold: { label: t.shortcut.hold, help: t.shortcut.holdHelp },
  Toggle: { label: t.shortcut.toggle, help: t.shortcut.toggleHelp },
  HoldOrToggle: {
    label: t.shortcut.holdOrToggle,
    help: t.shortcut.holdOrToggleHelp,
  },
});

function SettingsWindow() {
  const t = useT();
  const modes = activationModes(t);

  // Settings store
  const {
    audioDevices,
    setAudioDevices,
    selectedDevice,
    setSelectedDevice,
    shortcut,
    setShortcut,
    sttBackend,
    setSttBackend,
    model,
    setModel,
    language,
    setLanguage,
    hybridEngineEnabled,
    setHybridEngineEnabled,
    hybridThresholdSecs,
    setHybridThresholdSecs,
    installedModels,
    setInstalledModels,
    downloadingModel,
    setDownloadingModel,
    downloadProgress,
    setDownloadProgress,
    autostart,
    setAutostart,
    gpuInfo,
    setGpuInfo,
    gpuStatus,
    setGpuStatus,
    useGpuAcceleration,
    setUseGpuAcceleration,
    audioFeedbackEnabled,
    setAudioFeedbackEnabled,
    audioFeedbackVolume,
    setAudioFeedbackVolume,
    modelUnloadTimeout,
    setModelUnloadTimeout,
    ollamaEnabled,
    setOllamaEnabled,
    ollamaUrl,
    setOllamaUrl,
    ollamaModel,
    setOllamaModel,
    pasteMethod,
    setPasteMethod,
    shortcutActivation,
    setShortcutActivation,
    holdThresholdMs,
    setHoldThresholdMs,
    customWords,
    setCustomWords,
    customWordsThreshold,
    setCustomWordsThreshold,
    fillerRemovalEnabled,
    setFillerRemovalEnabled,
    stutterCollapseEnabled,
    setStutterCollapseEnabled,
    ollamaStatus,
    setOllamaStatus,
    isRefreshing,
    setIsRefreshing,
    saveStatus,
    saveStatusIsError,
    setSaveStatus,
    uiLanguage,
    setUiLanguage,
  } = useSettingsStore();

  // System store
  const {
    currentPlatform,
    setPlatform,
    permissionsInstalled,
    setPermissionsInstalled,
    uinputAvailable,
    setUinputAvailable,
    gnomeExtInstalled,
    setGnomeExtInstalled,
    gnomeExtEnabled,
    setGnomeExtEnabled,
    isGnomeWayland,
    setIsGnomeWayland,
    isInstallingSystem,
    setIsInstallingSystem,
    isInstallingGnomeExt,
    setIsInstallingGnomeExt,
    isTogglingAutostart,
    setIsTogglingAutostart,
  } = useSystemStore();

  // Local UI state
  const [isCapturing, setIsCapturing] = useState(false);
  const [isSaving, setIsSaving] = useState(false);
  const [gnomeExtReason, setGnomeExtReason] = useState<GnomeExtensionReason | null>(null);
  const [gnomeExtCanEnable, setGnomeExtCanEnable] = useState(false);
  const [isEnablingGnomeExt, setIsEnablingGnomeExt] = useState(false);
  const [activeSection, setActiveSection] = useState("interface");
  const inputRef = useRef<HTMLInputElement>(null);
  // The shortcut in place before a capture started, restored on Escape or blur so a
  // stray click never replaces the user's hotkey with a default.
  const previousShortcutRef = useRef("");
  // The device name the backend actually records with. The list of devices loads in
  // parallel with the settings, so the match happens once both are here (effect below);
  // selecting by stored index alone picks a different microphone whenever the list order
  // changes, and Save then silently rewrites the config with that wrong device.
  const [configuredDeviceName, setConfiguredDeviceName] = useState<string | null>(null);
  // What the backend has loaded. Save compares against it to tell the user when it is
  // about to reload a multi-GB model rather than just write a file.
  const loadedEngineRef = useRef<{
    model: string;
    language: string;
    sttBackend: string;
    useGpu: boolean;
  } | null>(null);
  const sectionRefs = useRef<Record<string, HTMLDivElement | null>>({});
  const lastVolumeRef = useRef(0.7);
  // key_delay_ms has no control in this window, so its value has to be round-tripped:
  // saving a literal would silently overwrite whatever the backend holds, and fight the
  // migration in config.rs on every save. Default mirrors DEFAULT_KEY_DELAY_MS there.
  const keyDelayMsRef = useRef(60);
  const [runtimeStatus, setRuntimeStatus] = useState<RuntimeStatus | null>(null);

  // Footer facts: refreshed on open, on every return to idle (engine changes) and
  // when a dictation's latency has been measured.
  useEffect(() => {
    const refresh = () => {
      void commands.getRuntimeStatus().then(setRuntimeStatus);
    };
    refresh();
    const unlistenStatus = listen<{ status: string }>("status-changed", (event) => {
      if (event.payload.status === "idle") refresh();
    });
    // Sent after the paste, once the latency is known (idle is announced before it).
    const unlistenLatency = listen("latency-measured", refresh);
    return () => {
      void unlistenStatus.then((stop) => stop());
      void unlistenLatency.then((stop) => stop());
    };
  }, []);

  // One source of truth for what this window is written in: whatever the store
  // holds, whether it came from the backend on load, from the select below, or
  // from a Cancel that reloaded the saved value. Applied before saving on
  // purpose — the choice has to be readable before it is committed.
  useEffect(() => {
    useI18nStore.getState().setLanguage(toLanguageCode(uiLanguage));
  }, [uiLanguage]);

  // Detect platform on mount
  useEffect(() => {
    try {
      const p = platform();
      setPlatform(p as "linux" | "windows" | "macos" | "unknown");
    } catch {
      setPlatform("linux");
    }
  }, [setPlatform]);

  // The running binary's version (tauri.conf.json), so « À propos » cannot drift
  // from a release the way a literal did.
  const [appVersion, setAppVersion] = useState<string | null>(null);
  useEffect(() => {
    getVersion()
      .then(setAppVersion)
      .catch(() => setAppVersion(null));
  }, []);

  const loadAudioDevices = useCallback(async () => {
    try {
      const result = await commands.getAudioDevices();
      if (result.status === "ok") {
        setAudioDevices(result.data);
      } else {
        console.error("Failed to load audio devices:", result.error);
      }
    } catch (error) {
      console.error("Failed to load audio devices:", error);
    }
  }, [setAudioDevices]);

  const loadSettings = useCallback(async () => {
    try {
      const result = await commands.loadSettings();
      if (result.status === "ok") {
        setShortcut(result.data.shortcut);
        keyDelayMsRef.current = result.data.key_delay_ms;
        setSelectedDevice(result.data.audio_device_index, result.data.audio_device_name ?? "");
        setConfiguredDeviceName(result.data.audio_device_name ?? null);
        setSttBackend(result.data.stt_backend ?? "whisper");
        setModel(result.data.model);
        setLanguage(result.data.language);
        setHybridEngineEnabled(result.data.hybrid_engine_enabled ?? false);
        setHybridThresholdSecs(result.data.hybrid_threshold_secs ?? 20);
        setUseGpuAcceleration(result.data.use_gpu ?? false);
        setAudioFeedbackEnabled(result.data.audio_feedback_enabled ?? true);
        setAudioFeedbackVolume(result.data.audio_feedback_volume ?? 0.7);
        setModelUnloadTimeout(result.data.model_unload_timeout ?? "Never");
        setOllamaEnabled(result.data.ollama_enabled ?? false);
        setOllamaUrl(result.data.ollama_url ?? "http://localhost:11434");
        setOllamaModel(result.data.ollama_model ?? "mistral");
        setPasteMethod(result.data.paste_method ?? "Direct");
        setShortcutActivation(result.data.shortcut_activation ?? "Hold");
        setHoldThresholdMs(
          clampHoldThreshold(result.data.hold_threshold_ms ?? HOLD_THRESHOLD.default),
        );
        setUiLanguage(result.data.ui_language ?? "En");
        // No control in this window for these four: without the round-trip, Save would
        // overwrite whatever the backend holds with the store defaults.
        setCustomWords(result.data.custom_words ?? []);
        setCustomWordsThreshold(result.data.custom_words_threshold ?? 0.18);
        setFillerRemovalEnabled(result.data.filler_removal_enabled ?? true);
        setStutterCollapseEnabled(result.data.stutter_collapse_enabled ?? true);
        loadedEngineRef.current = {
          model: result.data.model,
          language: result.data.language,
          sttBackend: result.data.stt_backend ?? "whisper",
          useGpu: result.data.use_gpu ?? false,
        };
      } else {
        console.error("Failed to load settings:", result.error);
      }
    } catch (error) {
      console.error("Failed to load settings:", error);
    }
  }, [
    setShortcut,
    setSelectedDevice,
    setSttBackend,
    setModel,
    setLanguage,
    setHybridEngineEnabled,
    setHybridThresholdSecs,
    setUseGpuAcceleration,
    setAudioFeedbackEnabled,
    setAudioFeedbackVolume,
    setModelUnloadTimeout,
    setOllamaEnabled,
    setOllamaUrl,
    setOllamaModel,
    setPasteMethod,
    setShortcutActivation,
    setHoldThresholdMs,
    setUiLanguage,
    setCustomWords,
    setCustomWordsThreshold,
    setFillerRemovalEnabled,
    setStutterCollapseEnabled,
  ]);

  // Match the configured microphone by name once the device list is in, then forget the
  // name so a later refresh of the list does not override a choice the user just made.
  useEffect(() => {
    if (configuredDeviceName === null || audioDevices.length === 0) return;
    const match = audioDevices.find((d) => d.raw_name === configuredDeviceName);
    if (match) setSelectedDevice(match.index, match.raw_name);
    setConfiguredDeviceName(null);
  }, [audioDevices, configuredDeviceName, setSelectedDevice]);

  const checkPermissions = useCallback(async () => {
    try {
      // Returns boolean directly (no Result wrapper)
      const installed = await commands.checkEvdevPermissions();
      setPermissionsInstalled(installed);
    } catch (error) {
      console.error("Failed to check permissions:", error);
    }
  }, [setPermissionsInstalled]);

  const checkUinput = useCallback(async () => {
    try {
      // Returns boolean directly (no Result wrapper)
      const available = await commands.checkUinputAvailable();
      setUinputAvailable(available);
    } catch (error) {
      console.error("Failed to check uinput:", error);
    }
  }, [setUinputAvailable]);

  // Files left in the models folder that no catalogue entry claims: a model from
  // a previous format, an interrupted download. Shown so the space can be
  // reclaimed on purpose — nothing here is ever deleted automatically.
  const [orphanedModels, setOrphanedModels] = useState<OrphanedModel[]>([]);
  const loadOrphanedModels = useCallback(async () => {
    try {
      setOrphanedModels(await commands.listOrphanedModels());
    } catch (_error) {
      setOrphanedModels([]);
    }
  }, []);

  const removeOrphanedModel = useCallback(
    async (name: string) => {
      const result = await commands.deleteOrphanedModel(name);
      if (result.status === "error") {
        setSaveStatus(translations().models.deleteFailed(result.error), true);
        return;
      }
      await loadOrphanedModels();
    },
    [loadOrphanedModels, setSaveStatus],
  );

  const loadInstalledModels = useCallback(async () => {
    try {
      const result = await commands.getInstalledModels();
      if (result.status === "ok") {
        setInstalledModels(result.data);
      }
    } catch (_error) {
      // Silent fail - models will show as empty
    }
  }, [setInstalledModels]);

  const checkGnomeExtension = useCallback(async () => {
    try {
      const result = await commands.checkFocusedWindowExtension();
      if (result.status === "ok") {
        setGnomeExtInstalled(result.data.installed);
        setGnomeExtEnabled(result.data.enabled);
        setIsGnomeWayland(result.data.is_gnome && result.data.is_wayland);
        setGnomeExtReason(result.data.reason);
        setGnomeExtCanEnable(result.data.can_enable);
      } else {
        console.error("Failed to check GNOME extension:", result.error);
      }
    } catch (error) {
      console.error("Failed to check GNOME extension:", error);
    }
  }, [setGnomeExtInstalled, setGnomeExtEnabled, setIsGnomeWayland]);

  const loadAutostart = useCallback(async () => {
    try {
      const enabled = await commands.getAutostartEnabled();
      setAutostart(enabled);
    } catch (error) {
      console.error("Failed to load autostart status:", error);
    }
  }, [setAutostart]);

  const loadGpuInfo = useCallback(async () => {
    try {
      const result = await commands.getGpuInfo();
      if (result.status === "ok") {
        setGpuInfo(result.data);
      }
    } catch (error) {
      console.error("Failed to load GPU info:", error);
    }
  }, [setGpuInfo]);

  const loadGpuStatus = useCallback(async () => {
    try {
      const result = await commands.getGpuStatus();
      if (result.status === "ok") {
        setGpuStatus(result.data);
      }
    } catch (error) {
      console.error("Failed to load GPU status:", error);
    }
  }, [setGpuStatus]);

  // Parakeet and Canary run through ONNX Runtime (CUDA), not Whisper's Vulkan backend:
  // the Performance card describes whichever engine is active.
  const onnxEngine = sttBackend === "parakeet" || sttBackend === "canary";
  const [onnxAccel, setOnnxAccel] = useState<OnnxAccelStatus | null>(null);
  // CUDA 12 / cuDNN 9 runtime download (started by the backend when it is missing).
  const [cudaRuntime, setCudaRuntime] = useState<DownloadProgress | null>(null);
  const [cudaRuntimeError, setCudaRuntimeError] = useState<string | null>(null);
  const [onnxAccelEpoch, setOnnxAccelEpoch] = useState(0);

  // biome-ignore lint/correctness/useExhaustiveDependencies: onnxAccelEpoch only forces a re-read after the runtime download
  useEffect(() => {
    if (!onnxEngine) return;
    let cancelled = false;
    setOnnxAccel(null);
    commands
      .getOnnxAccelStatus(useGpuAcceleration)
      .then((result) => {
        if (!cancelled && result.status === "ok") setOnnxAccel(result.data);
      })
      .catch((error) => console.error("Failed to load ONNX acceleration status:", error));
    return () => {
      cancelled = true;
    };
  }, [onnxEngine, useGpuAcceleration, onnxAccelEpoch]);

  useEffect(() => {
    if (!onnxEngine) return;
    void commands.getCudaRuntimeProgress().then((progress) => {
      if (progress) setCudaRuntime(progress);
    });
    const unlisten = listen<DownloadProgress>("cuda-runtime-progress", (event) => {
      setCudaRuntime(event.payload);
      if (event.payload.status === "complete") setOnnxAccelEpoch((n) => n + 1);
    });
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, [onnxEngine]);

  const cudaRuntimeRunning =
    cudaRuntime?.status === "starting" || cudaRuntime?.status === "downloading";

  const startCudaRuntimeDownload = async () => {
    setCudaRuntimeError(null);
    const result = await commands.installCudaRuntime();
    if (result.status === "ok") setOnnxAccel(result.data);
    else setCudaRuntimeError(result.error);
  };

  // Whisper needs a Vulkan/Metal GPU that has not been auto-disabled; the ONNX engines
  // need a CUDA build and an NVIDIA card (the switch stays usable when the provider
  // merely failed to load, so a fix can be retried).
  const gpuToggleDisabled = onnxEngine
    ? onnxAccel?.fallback === "no_cuda_build" || onnxAccel?.fallback === "no_nvidia"
    : !gpuInfo?.available || gpuInfo?.disabled_by_failures;

  const checkOllama = useCallback(async () => {
    try {
      const result = await commands.checkOllamaStatus();
      if (result.status === "ok") {
        setOllamaStatus(result.data);
      }
    } catch (_error) {
      setOllamaStatus({ available: false, model: ollamaModel, url: ollamaUrl });
    }
  }, [ollamaUrl, ollamaModel, setOllamaStatus]);

  const handleResetGpuFailures = async () => {
    try {
      const result = await commands.resetGpuFailureCount();
      if (result.status === "ok") {
        await message(result.data, {
          title: t.performance.gpuResetTitle,
          kind: "info",
        });
        // Reload GPU info and status to reflect changes
        await loadGpuInfo();
        await loadGpuStatus();
      } else {
        console.error("Failed to reset GPU failures:", result.error);
      }
    } catch (error) {
      console.error("Failed to reset GPU failures:", error);
    }
  };

  const handleToggleAutostart = async (enabled: boolean) => {
    setIsTogglingAutostart(true);
    try {
      const result = await commands.setAutostartEnabled(enabled);
      if (result.status === "ok") {
        setAutostart(enabled);
      } else {
        console.error("Failed to toggle autostart:", result.error);
        await message(t.system.autostartFailed(result.error), {
          title: t.common.error,
          kind: "error",
        });
      }
    } catch (error) {
      console.error("Failed to toggle autostart:", error);
      await message(t.system.autostartFailed(String(error)), {
        title: t.common.error,
        kind: "error",
      });
    } finally {
      setIsTogglingAutostart(false);
    }
  };

  const handleDownloadModel = async (modelName: string) => {
    const modelInfo = installedModels.find((m) => m.name === modelName);
    if (!modelInfo) return;

    const confirmed = await confirm(t.models.confirmBody(modelName, modelInfo.size_mb), {
      title: t.models.confirmTitle,
      kind: "info",
    });

    if (!confirmed) return;

    setDownloadingModel(modelName);
    setDownloadProgress(0);

    try {
      const result = await commands.downloadModel(modelName);
      if (result.status === "ok") {
        // Show 100% complete for 1.5 seconds
        setDownloadProgress(100);
        await new Promise((r) => setTimeout(r, 1500));
        await loadInstalledModels();
      } else {
        await message(t.models.downloadFailed(result.error), {
          title: t.common.error,
          kind: "error",
        });
      }
    } catch (error) {
      await message(t.models.downloadFailed(String(error)), {
        title: t.common.error,
        kind: "error",
      });
    } finally {
      setDownloadingModel(null);
      setDownloadProgress(0);
    }
  };

  useEffect(() => {
    void loadAudioDevices();
    void loadSettings();
    void checkPermissions();
    void checkUinput();
    void loadInstalledModels();
    void loadOrphanedModels();
    void checkGnomeExtension();
    void loadAutostart();
    void loadGpuInfo();
    void loadGpuStatus();
  }, [
    loadAudioDevices,
    loadSettings,
    checkPermissions,
    checkUinput,
    loadInstalledModels,
    loadOrphanedModels,
    checkGnomeExtension,
    loadAutostart,
    loadGpuInfo,
    loadGpuStatus,
  ]);

  // The extension state changes outside the app (Extensions app, gsettings): refresh it
  // whenever the user comes back to this window.
  useEffect(() => {
    const onFocus = () => void checkGnomeExtension();
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [checkGnomeExtension]);

  // The window is hidden, never destroyed: edits abandoned with the close button or
  // Alt+F4 would otherwise still be on screen the next time it is shown, looking saved.
  useEffect(() => {
    const onVisibility = () => {
      if (document.visibilityState !== "visible") return;
      void loadSettings();
      void loadInstalledModels();
    };
    document.addEventListener("visibilitychange", onVisibility);
    return () => document.removeEventListener("visibilitychange", onVisibility);
  }, [loadSettings, loadInstalledModels]);

  useEffect(() => {
    const unlistenProgress = listen<DownloadProgress>("model-download-progress", (event) => {
      setDownloadProgress(event.payload.percent);
    });

    const unlistenComplete = listen("model-download-complete", () => {
      // Refresh models list when download completes
      void loadInstalledModels();
    });

    return () => {
      void unlistenProgress.then((fn) => fn());
      void unlistenComplete.then((fn) => fn());
    };
  }, [loadInstalledModels, setDownloadProgress]);

  // Picked from the tray: already saved, so mirror it here or a later Save from
  // this window would write the old value back.
  useEffect(() => {
    const unlisten = listen<string>("spoken-language-changed", (event) => {
      setLanguage(event.payload);
      if (loadedEngineRef.current) loadedEngineRef.current.language = event.payload;
    });
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, [setLanguage]);

  const startShortcutCapture = () => {
    if (isCapturing) return;
    previousShortcutRef.current = shortcut;
    setIsCapturing(true);
    inputRef.current?.focus();
  };

  const cancelShortcutCapture = () => {
    if (!isCapturing) return;
    setShortcut(previousShortcutRef.current);
    setIsCapturing(false);
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (!isCapturing) {
      // Keyboard users reach the field with Tab; Enter or Space starts the capture.
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        startShortcutCapture();
      }
      return;
    }

    // Escape cancels; Tab and Enter are never a hotkey (Tab moves focus, the blur cancels).
    // stopPropagation keeps the window-level Escape (close) from seeing the same event:
    // React re-renders synchronously here, so that listener would already see
    // isCapturing === false by the time the native event reaches it.
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      cancelShortcutCapture();
      return;
    }
    if (e.key === "Tab" || e.key === "Enter") return;

    e.preventDefault();
    e.stopPropagation();

    const modifiers: string[] = [];
    if (e.ctrlKey) modifiers.push("Ctrl");
    if (e.altKey) modifiers.push("Alt");
    if (e.shiftKey) modifiers.push("Shift");
    if (e.metaKey) modifiers.push("Super");

    let key = e.key;

    if (key === " ") key = "Space";
    else if (key.length === 1) key = key.toUpperCase();

    if (key === "Control" || key === "Alt" || key === "Shift" || key === "Meta") return;

    const newShortcut = [...modifiers, key].join("+");
    setShortcut(newShortcut);
    setIsCapturing(false);
  };

  // Map mouse button numbers to readable names
  const getMouseButtonName = (button: number): string => {
    switch (button) {
      case 0:
        return "MouseLeft";
      case 1:
        return "MouseMiddle";
      case 2:
        return "MouseRight";
      case 3:
        return "Mouse4"; // Back button on gaming mice
      case 4:
        return "Mouse5"; // Forward button on gaming mice
      default:
        return `Mouse${button + 1}`;
    }
  };

  const handleMouseDown = (e: React.MouseEvent) => {
    if (!isCapturing) return;

    // Ignore left click (button 0) as it's used for UI interaction
    // Allow right click (2), middle click (1), and extra buttons (3, 4, etc.)
    if (e.button === 0) return;

    e.preventDefault();
    e.stopPropagation();

    const modifiers: string[] = [];
    if (e.ctrlKey) modifiers.push("Ctrl");
    if (e.altKey) modifiers.push("Alt");
    if (e.shiftKey) modifiers.push("Shift");
    if (e.metaKey) modifiers.push("Super");

    const buttonName = getMouseButtonName(e.button);
    const newShortcut = [...modifiers, buttonName].join("+");
    setShortcut(newShortcut);
    setIsCapturing(false);
  };

  const handleBlur = () => {
    cancelShortcutCapture();
  };

  const handleRefreshDevices = async () => {
    setIsRefreshing(true);
    try {
      await loadAudioDevices();
    } catch (error) {
      console.error("Failed to refresh audio devices:", error);
    } finally {
      setIsRefreshing(false);
    }
  };

  const handleSave = async () => {
    if (isSaving) return;
    setIsSaving(true);
    try {
      // save_settings reloads the engine inline when any of these changed, which takes
      // seconds for a multi-GB Whisper: say so instead of hanging on "Enregistrement…".
      const loaded = loadedEngineRef.current;
      const engineReload =
        loaded !== null &&
        (loaded.model !== model ||
          loaded.language !== language ||
          loaded.sttBackend !== sttBackend ||
          loaded.useGpu !== useGpuAcceleration);
      const modelLabel = installedModels.find((m) => m.name === model)?.display_name ?? model;
      setSaveStatus(engineReload ? t.save.savingAndLoading(modelLabel) : t.save.saving);

      const selectedDeviceName =
        audioDevices.find((d) => d.index === selectedDevice)?.raw_name || null;

      // Get model path for the selected model
      const selectedModel = installedModels.find((m) => m.name === model);
      const modelPath = selectedModel?.installed ? selectedModel.url : null;

      const config: AppConfig = {
        shortcut,
        audio_device_index: selectedDevice,
        audio_device_name: selectedDeviceName,
        model,
        key_delay_ms: keyDelayMsRef.current,
        language,
        model_path: modelPath,
        use_gpu: useGpuAcceleration,
        audio_feedback_enabled: audioFeedbackEnabled,
        audio_feedback_volume: audioFeedbackVolume,
        model_unload_timeout: modelUnloadTimeout,
        ollama_enabled: ollamaEnabled,
        ollama_url: ollamaUrl,
        ollama_model: ollamaModel,
        paste_method: pasteMethod,
        custom_words: customWords,
        custom_words_threshold: customWordsThreshold,
        filler_removal_enabled: fillerRemovalEnabled,
        stutter_collapse_enabled: stutterCollapseEnabled,
        stt_backend: sttBackend,
        shortcut_activation: shortcutActivation,
        hold_threshold_ms: holdThresholdMs,
        hybrid_engine_enabled: hybridEngineEnabled,
        hybrid_threshold_secs: hybridThresholdSecs,
        ui_language: uiLanguage,
      };

      const result = await commands.saveSettings(config);
      if (result.status === "ok") {
        loadedEngineRef.current = {
          model,
          language,
          sttBackend,
          useGpu: useGpuAcceleration,
        };
        setSaveStatus(engineReload ? t.save.savedAndLoaded(modelLabel) : t.save.saved);
        // Leave the confirmation on screen long enough to be read before the window goes.
        await new Promise((resolve) => setTimeout(resolve, 700));
        await getCurrentWindow().hide();
        setSaveStatus("");
      } else {
        setSaveStatus(t.save.failed(result.error), true);
        console.error("Failed to save settings:", result.error);
      }
    } catch (error) {
      setSaveStatus(t.save.failed(String(error)), true);
      console.error("Failed to save settings:", error);
    } finally {
      setIsSaving(false);
    }
  };

  // Drop unsaved edits: hide, then reload what the backend actually holds.
  const handleCancel = async () => {
    if (isSaving) return;
    setSaveStatus("");
    await getCurrentWindow().hide();
    void loadSettings();
  };

  const handleInstallSystem = async () => {
    const confirmed = await confirm(t.system.confirmInstallBody, {
      title: t.system.confirmInstallTitle,
      kind: "warning",
    });

    if (!confirmed) return;

    setIsInstallingSystem(true);

    try {
      const result = await commands.installSystemDependencies();

      if (result.status === "ok") {
        if (result.data.includes("restart")) {
          await relaunch();
        } else {
          await message(result.data, { title: t.common.success, kind: "info" });
          await checkPermissions();
          await checkUinput();
        }
      } else {
        await message(t.system.installFailed(result.error), {
          title: t.common.error,
          kind: "error",
        });
      }
    } catch (error) {
      await message(t.system.installFailed(String(error)), {
        title: t.common.error,
        kind: "error",
      });
    } finally {
      setIsInstallingSystem(false);
    }
  };

  const gnomeExtNeedsRelogin = gnomeExtInstalled && gnomeExtReason === "needs_relogin";

  const handleInstallGnomeExtension = async () => {
    const confirmed = await confirm(t.gnome.confirmInstallBody, {
      title: t.gnome.confirmInstallTitle,
      kind: "info",
    });

    if (!confirmed) return;

    setIsInstallingGnomeExt(true);

    try {
      const result = await commands.installFocusedWindowExtension();
      if (result.status === "ok") {
        await message(result.data, { title: t.common.success, kind: "info" });
      } else {
        await message(t.system.installFailed(result.error), {
          title: t.common.error,
          kind: "error",
        });
      }
    } catch (error) {
      await message(t.system.installFailed(String(error)), {
        title: t.common.error,
        kind: "error",
      });
    } finally {
      setIsInstallingGnomeExt(false);
    }
  };

  const handleEnableGnomeExtension = async () => {
    setIsInstallingGnomeExt(true);
    setIsEnablingGnomeExt(true);
    try {
      const result = await commands.enableFocusedWindowExtension();
      if (result.status === "ok") {
        setGnomeExtEnabled(result.data.enabled);
        setGnomeExtReason(result.data.reason);
        setGnomeExtCanEnable(result.data.can_enable);
      } else {
        await message(result.error, { title: t.common.error, kind: "error" });
      }
    } catch (error) {
      await message(String(error), { title: t.common.error, kind: "error" });
    } finally {
      setIsEnablingGnomeExt(false);
      setIsInstallingGnomeExt(false);
    }
  };

  const handleRemoveGnomeExtension = async () => {
    const confirmed = await confirm(t.gnome.confirmRemoveBody, {
      title: t.gnome.confirmRemoveTitle,
      kind: "warning",
    });

    if (!confirmed) return;

    setIsInstallingGnomeExt(true);

    try {
      const result = await commands.removeFocusedWindowExtension();
      if (result.status === "ok") {
        await message(result.data, { title: t.common.success, kind: "info" });
        await checkGnomeExtension();
      } else {
        await message(t.system.removeFailed(result.error), {
          title: t.common.error,
          kind: "error",
        });
      }
    } catch (error) {
      await message(t.system.removeFailed(String(error)), {
        title: t.common.error,
        kind: "error",
      });
    } finally {
      setIsInstallingGnomeExt(false);
    }
  };

  const systemDepsInstalled = permissionsInstalled && uinputAvailable;

  // Hybrid mode only makes sense with Whisper as primary: `model` is one field, so a
  // Parakeet primary has no Whisper model to hand long dictations to.
  const hybridAvailable = sttBackend === "whisper";
  // Mirrors `HybridPolicy::effective_threshold_secs` in src-tauri/src/stt/hybrid.rs:
  // Parakeet detects the language itself and cannot be told one, so naming a language
  // holds its share of the work down. Kept in sync by hand — a Rust constant does not
  // cross into the bundle.
  const languageCapsThreshold =
    language !== "auto" && hybridThresholdSecs > PARAKEET_LANGUAGE_SAFE_SECS;
  const parakeetInstalled = installedModels.some(
    (m) => m.engine_type === "parakeet" && m.installed,
  );

  // Ctrl+S saves, Escape cancels, unless a capture or an open menu owns the key.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (isCapturing || e.defaultPrevented) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        void handleSave();
        return;
      }
      if (e.key === "Escape" && !document.querySelector("[data-radix-popper-content-wrapper]")) {
        e.preventDefault();
        void handleCancel();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  });

  return (
    <div className="flex flex-col h-screen overflow-hidden bg-background">
      {/* Sidebar + Content */}
      <div className="flex flex-1 min-h-0">
        {/* Sidebar Navigation */}
        <nav
          aria-label={t.window.sectionsNav}
          className="flex-none w-48 border-r border-border bg-muted/30 py-2 overflow-y-auto"
        >
          {[
            { id: "interface", icon: Languages, label: t.nav.interface },
            { id: "audio", icon: Mic, label: t.nav.audio },
            { id: "shortcut", icon: Keyboard, label: t.nav.shortcut },
            { id: "stt", icon: Brain, label: t.nav.stt },
            { id: "performance", icon: Cpu, label: t.nav.performance },
            { id: "models", icon: Download, label: t.nav.models },
            { id: "system", icon: Settings, label: t.nav.system },
            ...(isGnomeWayland ? [{ id: "gnome", icon: Monitor, label: t.nav.terminal }] : []),
            { id: "feedback", icon: Volume2, label: t.nav.sounds },
            { id: "unload", icon: Clock, label: t.nav.unload },
            { id: "ollama", icon: SpellCheck, label: t.nav.ollama },
            { id: "history", icon: HistoryIcon, label: t.nav.history },
            { id: "about", icon: Info, label: t.nav.about },
          ].map(({ id, icon: Icon, label }) => (
            <button
              key={id}
              type="button"
              onClick={() => {
                setActiveSection(id);
                sectionRefs.current[id]?.scrollIntoView({
                  behavior: prefersReducedMotion() ? "auto" : "smooth",
                  block: "start",
                });
              }}
              aria-current={activeSection === id ? "true" : undefined}
              className={cn(
                "flex items-center gap-2.5 w-full px-4 py-2 text-sm transition-colors text-left",
                "focus-visible:outline-none focus-visible:ring-[3px] focus-visible:ring-inset focus-visible:ring-ring/50",
                activeSection === id
                  ? "bg-primary/10 text-foreground font-medium border-r-2 border-primary"
                  : "text-muted-foreground hover:text-foreground hover:bg-muted/50",
              )}
            >
              <Icon
                className={cn(
                  "h-4 w-4 shrink-0",
                  activeSection === id ? "text-foreground" : "text-muted-foreground",
                )}
              />
              {label}
            </button>
          ))}
        </nav>

        {/* Content */}
        <ScrollArea className="flex-1 min-h-0">
          <div className="p-6 space-y-6">
            {/* Interface language */}
            <Card
              ref={(el) => {
                sectionRefs.current.interface = el;
              }}
            >
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-lg">
                  <Languages className="h-5 w-5 text-muted-foreground" />
                  {t.uiLanguage.title}
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-2">
                <Label htmlFor="ui-language">{t.uiLanguage.label}</Label>
                <Select
                  value={uiLanguage}
                  onValueChange={(value) => {
                    setUiLanguage(value as UiLanguage);
                  }}
                >
                  <SelectTrigger id="ui-language">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="Fr">{t.uiLanguage.french}</SelectItem>
                    <SelectItem value="En">{t.uiLanguage.english}</SelectItem>
                  </SelectContent>
                </Select>
                <p className="text-xs text-muted-foreground">{t.uiLanguage.help}</p>
              </CardContent>
            </Card>

            {/* Audio Input */}
            <Card
              ref={(el) => {
                sectionRefs.current.audio = el;
              }}
            >
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-lg">
                  <Mic className="h-5 w-5 text-muted-foreground" />
                  {t.audio.title}
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-4">
                <div className="space-y-2">
                  <Label htmlFor="microphone">{t.audio.microphone}</Label>
                  <div className="flex gap-2">
                    <Select
                      value={String(selectedDevice)}
                      onValueChange={(value) => setSelectedDevice(Number(value))}
                    >
                      <SelectTrigger id="microphone" className="flex-1">
                        <SelectValue placeholder={t.audio.placeholder} />
                      </SelectTrigger>
                      <SelectContent className="max-w-[calc(100vw-15rem)]">
                        {audioDevices.map((device) => (
                          <SelectItem
                            key={device.index}
                            value={String(device.index)}
                            title={device.name}
                          >
                            <span className="truncate">{device.name}</span>
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                    <Button
                      variant="outline"
                      size="icon"
                      onClick={handleRefreshDevices}
                      disabled={isRefreshing}
                      aria-label={t.audio.refresh}
                    >
                      <RefreshCw
                        className={cn(
                          "h-4 w-4",
                          isRefreshing && "animate-spin motion-reduce:animate-none",
                        )}
                      />
                    </Button>
                  </div>
                </div>
              </CardContent>
            </Card>

            {/* Keyboard Shortcut */}
            <Card
              ref={(el) => {
                sectionRefs.current.shortcut = el;
              }}
            >
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-lg">
                  <Keyboard className="h-5 w-5 text-muted-foreground" />
                  {t.shortcut.title}
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-4">
                <div className="space-y-2">
                  <Label htmlFor="shortcut">{t.shortcut.key}</Label>
                  <div className="flex gap-2">
                    <Input
                      ref={inputRef}
                      id="shortcut"
                      type="text"
                      value={isCapturing ? "" : shortcut}
                      onClick={startShortcutCapture}
                      onKeyDown={handleKeyDown}
                      onMouseDown={handleMouseDown}
                      onBlur={handleBlur}
                      onContextMenu={(e) => e.preventDefault()}
                      readOnly
                      aria-describedby="shortcut-hint"
                      placeholder={isCapturing ? t.shortcut.capturing : t.shortcut.unset}
                      className={cn(
                        "flex-1 cursor-pointer",
                        isCapturing && "ring-[3px] ring-ring/50 border-ring bg-primary/10",
                      )}
                    />
                    <Button
                      type="button"
                      variant="outline"
                      onClick={isCapturing ? cancelShortcutCapture : startShortcutCapture}
                      onMouseDown={handleMouseDown}
                    >
                      {isCapturing ? t.common.cancel : t.shortcut.change}
                    </Button>
                  </div>
                  <p
                    id="shortcut-hint"
                    className="text-xs text-muted-foreground"
                    aria-live="polite"
                  >
                    {isCapturing ? t.shortcut.hintCapturing : t.shortcut.hintIdle}
                  </p>
                </div>

                {/* Shortcut activation */}
                <div className="space-y-2">
                  <Label htmlFor="shortcut-activation">{t.shortcut.activationMode}</Label>
                  <Select
                    value={shortcutActivation}
                    onValueChange={(v) => setShortcutActivation(v as ShortcutActivation)}
                  >
                    <SelectTrigger id="shortcut-activation">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {(Object.keys(modes) as ShortcutActivation[]).map((mode) => (
                        <SelectItem key={mode} value={mode}>
                          {modes[mode].label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <p className="text-xs text-muted-foreground">{modes[shortcutActivation].help}</p>
                </div>

                {shortcutActivation === "HoldOrToggle" && (
                  <div className="space-y-2">
                    <Label htmlFor="hold-threshold">
                      {t.shortcut.holdThreshold(holdThresholdMs)}
                    </Label>
                    <Slider
                      id="hold-threshold"
                      min={HOLD_THRESHOLD.min}
                      max={HOLD_THRESHOLD.max}
                      step={HOLD_THRESHOLD.step}
                      value={[holdThresholdMs]}
                      onValueChange={([v]) => setHoldThresholdMs(v)}
                    />
                    <p className="text-xs text-muted-foreground">
                      {t.shortcut.holdThresholdHelp(HOLD_THRESHOLD.default)}
                    </p>
                  </div>
                )}
              </CardContent>
            </Card>

            {/* Speech Recognition */}
            <Card
              ref={(el) => {
                sectionRefs.current.stt = el;
              }}
            >
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-lg">
                  <Brain className="h-5 w-5 text-muted-foreground" />
                  {t.stt.title}
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-4">
                <div className="space-y-2">
                  <Label htmlFor="stt-backend">{t.stt.backend}</Label>
                  <Select
                    value={sttBackend}
                    onValueChange={(value) => {
                      const next = value as typeof sttBackend;
                      setSttBackend(next);
                      const first = installedModels.find(
                        (m) => (m.engine_type ?? "whisper") === next && m.installed,
                      );
                      if (first) setModel(first.name);
                    }}
                  >
                    <SelectTrigger id="stt-backend">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="whisper">{t.stt.backendWhisper}</SelectItem>
                      <SelectItem value="parakeet">{t.stt.backendParakeet}</SelectItem>
                      <SelectItem value="canary">{t.stt.backendCanary}</SelectItem>
                      <SelectItem value="sense-voice" disabled>
                        {t.stt.backendSenseVoice}
                      </SelectItem>
                      <SelectItem value="moonshine" disabled>
                        {t.stt.backendMoonshine}
                      </SelectItem>
                    </SelectContent>
                  </Select>
                  <p className="text-xs text-muted-foreground">{t.stt.backendHelp}</p>
                </div>

                <div className="space-y-2">
                  <Label htmlFor="model">{t.stt.activeModel}</Label>
                  <Select value={model} onValueChange={setModel}>
                    <SelectTrigger id="model">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {installedModels
                        .filter((m) => (m.engine_type ?? "whisper") === sttBackend)
                        .map((modelInfo) => (
                          <SelectItem
                            key={modelInfo.name}
                            value={modelInfo.name}
                            disabled={!modelInfo.installed || modelInfo.coming_soon}
                          >
                            {modelInfo.display_name} - {modelInfo.size_mb} MB
                            {modelInfo.coming_soon && t.stt.comingSoonSuffix}
                            {!modelInfo.installed &&
                              !modelInfo.coming_soon &&
                              t.stt.notInstalledSuffix}
                          </SelectItem>
                        ))}
                    </SelectContent>
                  </Select>
                  {model && !installedModels.find((m) => m.name === model)?.installed && (
                    <p className="text-xs text-destructive">{t.stt.modelMissing(model)}</p>
                  )}
                  {/* The 1.9.0 format change leaves the previous .bin behind, and it is big.
                      Say so here, where the user discovers the model is missing, instead of
                      only in the engine log nobody reads. */}
                  {orphanedModels.length > 0 && (
                    <p className="text-xs text-muted-foreground">
                      {t.stt.orphansHint(
                        orphanedModels.length,
                        orphanedModels.reduce((sum, o) => sum + o.size_mb, 0),
                      )}
                    </p>
                  )}
                </div>

                {/* Hybrid mode: Parakeet for short dictations, Whisper beyond the threshold */}
                <div className="space-y-2">
                  <div className="flex items-center justify-between">
                    <div className="space-y-1">
                      <Label htmlFor="hybrid-engine">{t.stt.hybrid}</Label>
                      <p className="text-sm text-muted-foreground">{t.stt.hybridHelp}</p>
                    </div>
                    <Switch
                      id="hybrid-engine"
                      checked={hybridAvailable && hybridEngineEnabled}
                      onCheckedChange={setHybridEngineEnabled}
                      disabled={!hybridAvailable}
                    />
                  </div>
                  {!hybridAvailable && (
                    <p className="text-xs text-muted-foreground">{t.stt.hybridWhisperOnly}</p>
                  )}
                  {hybridAvailable && hybridEngineEnabled && !parakeetInstalled && (
                    <p className="text-xs text-destructive">{t.stt.hybridParakeetMissing}</p>
                  )}
                  {hybridAvailable && hybridEngineEnabled && (
                    <div className="space-y-2 pt-1">
                      <Label id="hybrid-threshold-label">
                        {t.stt.hybridThreshold(hybridThresholdSecs)}
                      </Label>
                      <Slider
                        aria-labelledby="hybrid-threshold-label"
                        min={3}
                        max={120}
                        step={1}
                        value={[hybridThresholdSecs]}
                        onValueChange={([v]) => setHybridThresholdSecs(v)}
                      />
                      {languageCapsThreshold && (
                        <p className="text-xs text-muted-foreground">
                          {t.stt.hybridLanguageCapped(
                            hybridThresholdSecs,
                            PARAKEET_LANGUAGE_SAFE_SECS,
                          )}
                        </p>
                      )}
                    </div>
                  )}
                </div>

                <div className="space-y-2">
                  <Label htmlFor="language">{t.stt.spokenLanguage}</Label>
                  <Select value={language} onValueChange={setLanguage}>
                    <SelectTrigger id="language">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="auto">{t.stt.languageAuto}</SelectItem>
                      <SelectItem value="fr">Français (French)</SelectItem>
                      <SelectItem value="en">English</SelectItem>
                      <SelectItem value="es">Español (Spanish)</SelectItem>
                      <SelectItem value="de">Deutsch (German)</SelectItem>
                      <SelectItem value="it">Italiano (Italian)</SelectItem>
                      <SelectItem value="pt">Português (Portuguese)</SelectItem>
                      <SelectItem value="nl">Nederlands (Dutch)</SelectItem>
                      <SelectItem value="pl">Polski (Polish)</SelectItem>
                      <SelectItem value="ru">Русский (Russian)</SelectItem>
                      <SelectItem value="zh">中文 (Chinese)</SelectItem>
                      <SelectItem value="ja">日本語 (Japanese)</SelectItem>
                      <SelectItem value="ko">한국어 (Korean)</SelectItem>
                    </SelectContent>
                  </Select>
                  <p className="text-xs text-muted-foreground">{t.stt.spokenLanguageHelp}</p>
                </div>
              </CardContent>
            </Card>

            {/* Performance / GPU Acceleration */}
            <Card
              ref={(el) => {
                sectionRefs.current.performance = el;
              }}
            >
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-lg">
                  <Cpu className="h-5 w-5 text-muted-foreground" />
                  {t.performance.title}
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-4">
                {/* GPU Info */}
                <div className="flex items-center justify-between">
                  <div className="space-y-1">
                    <Label>{t.performance.gpuDetected}</Label>
                    <p className="text-sm text-muted-foreground">
                      {gpuInfo
                        ? gpuInfo.device_name || t.performance.noGpu
                        : t.performance.detecting}
                      {gpuInfo?.vram_mb
                        ? t.performance.vramSuffix(
                            gpuInfo.vram_mb >= 1024
                              ? `${(gpuInfo.vram_mb / 1024).toFixed(1)} GB`
                              : `${gpuInfo.vram_mb} MB`,
                          )
                        : ""}
                    </p>
                  </div>
                  {onnxEngine ? (
                    <Badge variant={onnxAccel?.cuda ? "default" : "secondary"}>
                      {onnxAccel
                        ? onnxAccel.cuda
                          ? t.performance.providerCuda
                          : t.performance.providerCpu
                        : "..."}
                    </Badge>
                  ) : (
                    <Badge variant={gpuInfo?.available ? "default" : "secondary"}>
                      {gpuInfo
                        ? gpuInfo.available
                          ? gpuInfo.backend
                          : t.performance.cpuOnly
                        : "..."}
                    </Badge>
                  )}
                </div>

                {/* VRAM Recommendation */}
                {!onnxEngine && gpuInfo?.vram_mb && gpuInfo.recommended_model && (
                  <div className="p-2 rounded-md bg-muted/50 border border-border">
                    <p className="text-sm text-muted-foreground">
                      {t.performance.recommendedModel}{" "}
                      <span className="font-medium text-foreground">
                        {gpuInfo.recommended_model}
                      </span>
                    </p>
                    {(() => {
                      // Mirrors model_vram_mb() in src-tauri/src/gpu.rs: the GGUF
                      // file plus its compute buffers. Quantised models need far
                      // less than the GGML ones this table used to describe.
                      const vramTable: Record<string, number> = {
                        "whisper-tiny": 100,
                        "whisper-base": 150,
                        "whisper-small": 450,
                        "whisper-medium": 1300,
                        "whisper-large-v3-turbo": 1400,
                        "whisper-large-v3": 1800,
                      };
                      const currentVram = vramTable[model] ?? 0;
                      const isTooLarge =
                        gpuInfo.vram_mb !== null && currentVram > gpuInfo.vram_mb * 0.7;
                      if (useGpuAcceleration && isTooLarge) {
                        return (
                          <p className="text-xs text-destructive mt-1">
                            {t.performance.vramWarning(model, gpuInfo.recommended_model)}
                          </p>
                        );
                      }
                      return null;
                    })()}
                  </div>
                )}

                {/* Current Mode Status: ONNX engines report the CUDA provider */}
                {onnxEngine && onnxAccel && (
                  <div className="flex items-center justify-between">
                    <div className="space-y-1">
                      <Label>{t.performance.currentMode}</Label>
                      <p className="text-sm text-muted-foreground">
                        {onnxAccel.fallback
                          ? t.performance.onnxFallback[onnxAccel.fallback](onnxAccel.detail)
                          : t.performance.runningNormally}
                      </p>
                    </div>
                    <Badge variant={onnxAccel.cuda ? "default" : "secondary"}>
                      {onnxAccel.cuda ? t.performance.gpuActiveCuda : t.performance.cpuMode}
                    </Badge>
                  </div>
                )}
                {/* CUDA runtime download: shown while the libraries are missing */}
                {onnxEngine &&
                  (onnxAccel?.fallback === "runtime_missing" || cudaRuntimeRunning) && (
                    <div className="space-y-2 p-2 rounded-md bg-muted/50 border border-border">
                      <p className="text-sm text-muted-foreground" aria-live="polite">
                        {cudaRuntimeRunning && cudaRuntime
                          ? t.performance.cudaRuntime.downloading(
                              cudaRuntime.downloaded_mb,
                              cudaRuntime.total_mb,
                            )
                          : cudaRuntime?.status === "cancelled"
                            ? t.performance.cudaRuntime.cancelled
                            : cudaRuntimeError || cudaRuntime?.status === "error"
                              ? t.performance.cudaRuntime.failed(cudaRuntimeError)
                              : t.performance.cudaRuntime.pending(
                                  onnxAccel?.runtime_download_mb ?? 0,
                                )}
                      </p>
                      {cudaRuntimeRunning && cudaRuntime && (
                        <Progress
                          value={cudaRuntime.percent}
                          className="h-2"
                          aria-label={t.performance.cudaRuntime.progressLabel}
                        />
                      )}
                      {cudaRuntimeRunning ? (
                        <Button
                          size="sm"
                          variant="outline"
                          onClick={() => void commands.cancelModelDownload("cuda-runtime")}
                        >
                          {t.performance.cudaRuntime.cancel}
                        </Button>
                      ) : (
                        <Button size="sm" variant="outline" onClick={startCudaRuntimeDownload}>
                          {t.performance.cudaRuntime.download(onnxAccel?.runtime_download_mb ?? 0)}
                        </Button>
                      )}
                    </div>
                  )}
                {!onnxEngine && gpuStatus && (
                  <div className="flex items-center justify-between">
                    <div className="space-y-1">
                      <Label>{t.performance.currentMode}</Label>
                      <p className="text-sm text-muted-foreground">
                        {gpuStatus.fallback_reason || t.performance.runningNormally}
                      </p>
                    </div>
                    <Badge variant={gpuStatus.mode === "gpu" ? "default" : "secondary"}>
                      {gpuStatus.mode === "gpu" ? t.performance.gpuActive : t.performance.cpuMode}
                    </Badge>
                  </div>
                )}

                {/* GPU Failure Warning */}
                {!onnxEngine && gpuInfo && gpuInfo.failure_count > 0 && (
                  <div className="flex items-center justify-between p-2 rounded-md bg-destructive/10 border border-destructive/30">
                    <div className="space-y-1">
                      <p className="text-sm text-destructive font-medium">
                        {gpuInfo.disabled_by_failures
                          ? t.performance.gpuDisabledAfter(gpuInfo.failure_count)
                          : t.performance.gpuFailures(gpuInfo.failure_count)}
                      </p>
                      <p className="text-xs text-muted-foreground">
                        {gpuInfo.disabled_by_failures
                          ? t.performance.gpuDisabledHelp
                          : t.performance.gpuFailuresHelp}
                      </p>
                    </div>
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={handleResetGpuFailures}
                      className="shrink-0"
                    >
                      <RefreshCw className="h-4 w-4 mr-1" />
                      {t.common.retry}
                    </Button>
                  </div>
                )}

                <Separator />

                {/* GPU Toggle */}
                <div className="flex items-center justify-between">
                  <div className="space-y-1">
                    <Label htmlFor="gpu-acceleration">{t.performance.gpuToggle}</Label>
                    <p className="text-sm text-muted-foreground">
                      {useGpuAcceleration ? t.performance.gpuOn : t.performance.gpuOff}
                    </p>
                  </div>
                  <Switch
                    id="gpu-acceleration"
                    checked={useGpuAcceleration}
                    onCheckedChange={setUseGpuAcceleration}
                    disabled={gpuToggleDisabled}
                  />
                </div>

                {gpuToggleDisabled && !gpuInfo?.disabled_by_failures && (
                  <p className="text-xs text-muted-foreground">{t.performance.gpuUnavailable}</p>
                )}
              </CardContent>
            </Card>

            {/* Model Management */}
            <Card
              ref={(el) => {
                sectionRefs.current.models = el;
              }}
            >
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-lg">
                  <Download className="h-5 w-5 text-muted-foreground" />
                  {t.models.title}
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-3">
                <p className="text-sm text-muted-foreground">{t.models.intro}</p>

                {orphanedModels.length > 0 && (
                  <div className="rounded-lg border border-border p-3 space-y-2">
                    <div className="flex items-baseline justify-between gap-2">
                      <h3 className="text-sm font-medium">{t.models.orphansTitle}</h3>
                      <span className="text-xs text-muted-foreground">
                        {t.models.orphansReclaimable(
                          orphanedModels.reduce((sum, o) => sum + o.size_mb, 0),
                        )}
                      </span>
                    </div>
                    <p className="text-xs text-muted-foreground">{t.models.orphansHelp}</p>
                    {orphanedModels.map((orphan) => (
                      <div key={orphan.name} className="flex items-center justify-between gap-3">
                        <span className="min-w-0 truncate text-sm" title={orphan.path}>
                          {orphan.name}
                          <span className="ml-2 text-xs text-muted-foreground">
                            {t.models.sizeMb(orphan.size_mb)}
                          </span>
                        </span>
                        <Button
                          variant="outline"
                          size="sm"
                          onClick={() => void removeOrphanedModel(orphan.name)}
                        >
                          {t.common.delete}
                        </Button>
                      </div>
                    ))}
                  </div>
                )}

                {installedModels.map((modelInfo) => (
                  <div
                    key={modelInfo.name}
                    className="flex items-center justify-between p-3 rounded-lg border border-border"
                  >
                    <div className="flex-1">
                      <div className="flex items-center gap-2">
                        <span className="font-medium">{modelInfo.display_name}</span>
                        {modelInfo.installed && (
                          <Badge variant="default" className="text-xs">
                            {t.models.installed}
                          </Badge>
                        )}
                        {modelInfo.is_recommended && (
                          <Badge variant="secondary" className="text-xs">
                            {t.models.recommended}
                          </Badge>
                        )}
                        {modelInfo.coming_soon && (
                          <Badge variant="secondary" className="text-xs">
                            {t.models.comingSoon}
                          </Badge>
                        )}
                      </div>
                      <div className="text-sm text-muted-foreground mt-1">
                        {uiLanguage === "Fr"
                          ? modelInfo.description
                          : (modelInfo.description_en ?? modelInfo.description)}
                      </div>

                      {downloadingModel === modelInfo.name && (
                        <div className="mt-2 space-y-1">
                          <Progress value={downloadProgress} className="h-2" />
                          <p className="text-xs text-muted-foreground">
                            {t.models.downloading(downloadProgress.toFixed(1))}
                          </p>
                        </div>
                      )}
                    </div>

                    {!modelInfo.installed && !modelInfo.coming_soon && (
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={() => handleDownloadModel(modelInfo.name)}
                        disabled={downloadingModel !== null}
                      >
                        {t.models.download}
                      </Button>
                    )}
                  </div>
                ))}
              </CardContent>
            </Card>

            {/* System Setup */}
            <Card
              ref={(el) => {
                sectionRefs.current.system = el;
              }}
            >
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-lg">
                  <Settings className="h-5 w-5 text-muted-foreground" />
                  {t.system.title}
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-6">
                {/* System Dependencies (Linux-specific) */}
                {currentPlatform === "linux" && (
                  <div className="space-y-3">
                    <Label>{t.system.permissions}</Label>
                    <p className="text-sm text-muted-foreground">
                      {systemDepsInstalled ? t.system.permissionsOk : t.system.permissionsMissing}
                    </p>

                    <div className="flex flex-col gap-2">
                      <div className="flex items-center gap-2">
                        <Badge variant={permissionsInstalled ? "default" : "secondary"}>
                          {permissionsInstalled ? t.system.active : t.system.missing}
                        </Badge>
                        <span className="text-sm">{t.system.pushToTalk}</span>
                      </div>
                      <div className="flex items-center gap-2">
                        <Badge variant={uinputAvailable ? "default" : "secondary"}>
                          {uinputAvailable ? t.system.active : t.system.missing}
                        </Badge>
                        <span className="text-sm">{t.system.typing}</span>
                      </div>
                    </div>

                    <Button
                      onClick={handleInstallSystem}
                      disabled={isInstallingSystem || systemDepsInstalled}
                      variant={systemDepsInstalled ? "outline" : "default"}
                      size="sm"
                    >
                      {isInstallingSystem
                        ? t.common.installing
                        : systemDepsInstalled
                          ? t.system.configured
                          : t.system.configurePermissions}
                    </Button>
                  </div>
                )}

                {currentPlatform === "linux" && <Separator />}

                {/* Paste Method */}
                <div className="space-y-3">
                  <Label htmlFor="paste-method">{t.system.pasteMethod}</Label>
                  <p className="text-sm text-muted-foreground">{t.system.pasteMethodHelp}</p>
                  <Select
                    value={pasteMethod}
                    onValueChange={(v) => setPasteMethod(v as import("@/bindings").PasteMethod)}
                  >
                    <SelectTrigger id="paste-method">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="Direct">{t.system.pasteDirect}</SelectItem>
                      <SelectItem value="CtrlV">{t.system.pasteCtrlV}</SelectItem>
                      <SelectItem value="CtrlShiftV">{t.system.pasteCtrlShiftV}</SelectItem>
                      <SelectItem value="ShiftInsert">{t.system.pasteShiftInsert}</SelectItem>
                      <SelectItem value="None">{t.system.pasteNone}</SelectItem>
                    </SelectContent>
                  </Select>
                </div>

                <Separator />

                {/* Autostart */}
                <div className="space-y-3">
                  <Label htmlFor="autostart">{t.system.autostart}</Label>
                  <p className="text-sm text-muted-foreground">{t.system.autostartHelp}</p>
                  <div className="flex items-center justify-between">
                    <span className="text-sm">
                      {autostart ? t.system.autostartOn : t.system.autostartOff}
                    </span>
                    <Switch
                      id="autostart"
                      checked={autostart}
                      onCheckedChange={handleToggleAutostart}
                      disabled={isTogglingAutostart}
                    />
                  </div>
                </div>
              </CardContent>
            </Card>

            {/* GNOME Terminal Detection Extension (Linux/Wayland only) */}
            {isGnomeWayland && (
              <Card
                ref={(el) => {
                  sectionRefs.current.gnome = el;
                }}
              >
                <CardHeader className="pb-3">
                  <CardTitle className="flex items-center gap-2 text-lg">
                    <Monitor className="h-5 w-5 text-muted-foreground" />
                    {t.gnome.title}
                  </CardTitle>
                </CardHeader>
                <CardContent className="space-y-4">
                  <p className="text-sm text-muted-foreground">{t.gnome.intro}</p>

                  <div className="flex items-center justify-between">
                    <div className="flex items-center gap-2">
                      <Badge
                        variant={gnomeExtInstalled && gnomeExtEnabled ? "default" : "secondary"}
                      >
                        {gnomeExtInstalled && gnomeExtEnabled
                          ? t.gnome.active
                          : gnomeExtNeedsRelogin
                            ? t.gnome.pendingLogin
                            : gnomeExtInstalled
                              ? t.gnome.installedDisabled
                              : t.gnome.notInstalled}
                      </Badge>
                      <span className="text-sm">
                        {gnomeExtInstalled && gnomeExtEnabled
                          ? t.gnome.autoDetection
                          : t.gnome.fallbackDetection}
                      </span>
                    </div>

                    <div className="flex gap-2">
                      {gnomeExtInstalled && gnomeExtCanEnable && (
                        <Button
                          onClick={handleEnableGnomeExtension}
                          disabled={isInstallingGnomeExt}
                          size="sm"
                        >
                          {isEnablingGnomeExt ? t.gnome.enabling : t.gnome.enable}
                        </Button>
                      )}
                      {!gnomeExtInstalled && (
                        <Button
                          onClick={handleInstallGnomeExtension}
                          disabled={isInstallingGnomeExt}
                          size="sm"
                        >
                          {isInstallingGnomeExt ? t.common.installing : t.gnome.installExtension}
                        </Button>
                      )}
                      {gnomeExtInstalled && (
                        <Button
                          onClick={handleRemoveGnomeExtension}
                          disabled={isInstallingGnomeExt}
                          variant="destructive"
                          size="sm"
                        >
                          {t.common.delete}
                        </Button>
                      )}
                    </div>
                  </div>

                  {gnomeExtNeedsRelogin && (
                    <p className="text-sm text-muted-foreground">{t.gnome.pendingLoginHelp}</p>
                  )}
                  {gnomeExtInstalled &&
                    !gnomeExtEnabled &&
                    gnomeExtReason &&
                    gnomeExtReason !== "needs_relogin" && (
                      <p className="text-sm text-destructive">{t.gnome.reasons[gnomeExtReason]}</p>
                    )}
                </CardContent>
              </Card>
            )}

            {/* Audio Feedback */}
            <Card
              ref={(el) => {
                sectionRefs.current.feedback = el;
              }}
            >
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-lg">
                  <Volume2 className="h-5 w-5 text-muted-foreground" />
                  {t.sounds.title}
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-4">
                <div className="flex items-center justify-between">
                  <div className="space-y-1">
                    <Label htmlFor="audio-feedback">{t.sounds.notifications}</Label>
                    <p className="text-sm text-muted-foreground">{t.sounds.notificationsHelp}</p>
                  </div>
                  <Switch
                    id="audio-feedback"
                    checked={audioFeedbackEnabled}
                    onCheckedChange={setAudioFeedbackEnabled}
                  />
                </div>

                {audioFeedbackEnabled && (
                  <div className="space-y-2">
                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        onClick={() => {
                          if (audioFeedbackVolume > 0) {
                            lastVolumeRef.current = audioFeedbackVolume;
                            setAudioFeedbackVolume(0);
                          } else {
                            setAudioFeedbackVolume(lastVolumeRef.current || 0.7);
                          }
                        }}
                        className="rounded-md text-muted-foreground hover:text-foreground transition-colors focus-visible:outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
                        title={audioFeedbackVolume > 0 ? t.sounds.mute : t.sounds.unmute}
                        aria-label={audioFeedbackVolume > 0 ? t.sounds.mute : t.sounds.unmute}
                        aria-pressed={audioFeedbackVolume === 0}
                      >
                        {audioFeedbackVolume > 0 ? (
                          <Volume2 className="h-4 w-4" />
                        ) : (
                          <VolumeX className="h-4 w-4" />
                        )}
                      </button>
                      <Label id="audio-volume-label" className="flex-1">
                        {t.sounds.volume(Math.round(audioFeedbackVolume * 100))}
                      </Label>
                    </div>
                    <Slider
                      aria-labelledby="audio-volume-label"
                      min={0}
                      max={1}
                      step={0.05}
                      value={[audioFeedbackVolume]}
                      onValueChange={([v]) => setAudioFeedbackVolume(v)}
                    />
                  </div>
                )}
              </CardContent>
            </Card>

            {/* Model Unload Timeout */}
            <Card
              ref={(el) => {
                sectionRefs.current.unload = el;
              }}
            >
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-lg">
                  <Clock className="h-5 w-5 text-muted-foreground" />
                  {t.unload.title}
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-4">
                <div className="space-y-2">
                  <Label htmlFor="model-unload">{t.unload.label}</Label>
                  <p className="text-sm text-muted-foreground">{t.unload.help}</p>
                  <Select
                    value={modelUnloadTimeout}
                    onValueChange={(value) =>
                      setModelUnloadTimeout(value as "Never" | "Min5" | "Min15" | "Hour1")
                    }
                  >
                    <SelectTrigger id="model-unload">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="Never">{t.unload.never}</SelectItem>
                      <SelectItem value="Min5">{t.unload.min5}</SelectItem>
                      <SelectItem value="Min15">{t.unload.min15}</SelectItem>
                      <SelectItem value="Hour1">{t.unload.hour1}</SelectItem>
                    </SelectContent>
                  </Select>
                </div>
              </CardContent>
            </Card>

            {/* Ollama Integration */}
            <Card
              ref={(el) => {
                sectionRefs.current.ollama = el;
              }}
            >
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-lg">
                  <SpellCheck className="h-5 w-5 text-muted-foreground" />
                  {t.ollama.title}
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-4">
                <div className="flex items-center justify-between">
                  <div className="space-y-1">
                    <Label htmlFor="ollama-enabled">{t.ollama.correction}</Label>
                    <p className="text-sm text-muted-foreground">{t.ollama.correctionHelp}</p>
                  </div>
                  <Switch
                    id="ollama-enabled"
                    checked={ollamaEnabled}
                    onCheckedChange={(enabled) => {
                      setOllamaEnabled(enabled);
                      if (enabled) void checkOllama();
                    }}
                  />
                </div>

                {ollamaEnabled && (
                  <>
                    <div className="space-y-2">
                      <Label>{t.ollama.serverUrl}</Label>
                      <Input
                        value={ollamaUrl}
                        onChange={(e) => setOllamaUrl(e.target.value)}
                        placeholder="http://localhost:11434"
                      />
                    </div>

                    <div className="space-y-2">
                      <Label>{t.ollama.model}</Label>
                      <Input
                        value={ollamaModel}
                        onChange={(e) => setOllamaModel(e.target.value)}
                        placeholder="mistral"
                      />
                    </div>

                    <div className="flex items-center justify-between">
                      <div className="flex items-center gap-2">
                        <Badge variant={ollamaStatus?.available ? "default" : "secondary"}>
                          {ollamaStatus?.available ? t.ollama.connected : t.ollama.disconnected}
                        </Badge>
                        <span className="text-sm text-muted-foreground">
                          {ollamaStatus?.available
                            ? t.ollama.ready(ollamaStatus.model)
                            : t.ollama.unreachable}
                        </span>
                      </div>
                      <Button variant="outline" size="sm" onClick={() => void checkOllama()}>
                        <RefreshCw className="h-4 w-4 mr-1" />
                        {t.common.test}
                      </Button>
                    </div>
                  </>
                )}
              </CardContent>
            </Card>

            {/* Transcription history */}
            <div
              ref={(el) => {
                sectionRefs.current.history = el;
              }}
            >
              <HistorySection />
            </div>

            {/* About */}
            <Card
              ref={(el) => {
                sectionRefs.current.about = el;
              }}
            >
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-lg">
                  <Info className="h-5 w-5 text-muted-foreground" />
                  {t.about.title}
                </CardTitle>
              </CardHeader>
              <CardContent className="flex flex-col gap-4">
                <div>
                  <p className="text-sm text-muted-foreground">
                    KaraokeTyper{appVersion ? ` v${appVersion}` : ""}
                  </p>
                  <p className="text-sm text-muted-foreground">
                    {t.about.tagline(
                      currentPlatform === "macos"
                        ? "macOS"
                        : currentPlatform === "windows"
                          ? "Windows"
                          : "Linux",
                    )}
                  </p>
                </div>
                <UpdateChecker />
              </CardContent>
            </Card>
          </div>
        </ScrollArea>
      </div>

      {/* Fixed Footer */}
      <div className="flex-none flex items-center justify-end gap-4 px-6 py-4 border-t border-border">
        {runtimeStatus && (
          <p className="mr-auto text-xs text-muted-foreground tabular-nums">
            {t.footer.engine(
              runtimeStatus.engine,
              runtimeStatus.model,
              runtimeStatus.gpu ? t.footer.gpu : t.footer.cpu,
            )}
            {" · "}
            {runtimeStatus.last_latency_ms === null
              ? t.footer.noLatency
              : t.footer.latency(runtimeStatus.last_latency_ms)}
          </p>
        )}
        {saveStatus && (
          <output
            aria-live="polite"
            className={cn(
              "text-sm",
              saveStatusIsError ? "text-destructive" : "text-muted-foreground",
            )}
          >
            {saveStatus}
          </output>
        )}
        <Button variant="ghost" onClick={handleCancel} disabled={isSaving}>
          {t.common.cancel}
        </Button>
        <Button onClick={handleSave} disabled={isSaving}>
          {t.window.saveAndClose}
        </Button>
      </div>
    </div>
  );
}

export default SettingsWindow;
