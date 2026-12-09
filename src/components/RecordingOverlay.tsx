import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { type CSSProperties, useEffect, useLayoutEffect, useRef, useState } from "react";
import { commands } from "@/bindings";
import { initUiLanguage, useT } from "@/i18n";

/** States sent by the backend with `show-overlay` (lib.rs, shortcut_session.rs). */
type OverlayState =
  | "starting"
  | "recording"
  | "processing"
  | "done"
  | "cancelled"
  | "error"
  | "idle";

/** Codes sent by the backend with `overlay-error` (session_feedback.rs). */
type OverlayErrorCode =
  | "no_audio"
  | "mic_failed"
  | "model_missing"
  | "timeout"
  | "transcription_failed"
  | "typing_failed";

/** Payload of `audio-device` (audio.rs `DeviceNotice`). */
type DeviceNotice =
  | { kind: "fallback"; wanted: string; using: string }
  | { kind: "no_microphone" }
  | { kind: "restored" };

// Length of the fade-out. Must stay in sync with the `.overlay-pill` transition in
// src/styles/overlay.css and OVERLAY_FADE_OUT_MS in src-tauri/src/lib.rs: all three
// describe the same animation.
const FADE_OUT_MS = 180;

// Level (0..1, from the backend's dB meter) above which the mic counts as hearing
// something, and how long it may stay below before the overlay says so.
const SOUND_LEVEL = 0.08;
const SILENCE_HINT_MS = 1500;

// Meter: 7 bars, the newest level in the middle, older ones rippling outward.
// Gain per distance from the centre.
const BAR_GAIN = [1, 0.82, 0.62, 0.45] as const;
const BAR_DISTANCE = [3, 2, 1, 0, 1, 2, 3] as const;
// Per-frame easing towards the latest level: fast attack, slow release, so a
// syllable jumps up at once and the bars settle instead of flickering at 25 Hz.
const ATTACK = 0.55;
const RELEASE = 0.12;
// Resting height of a bar, as a fraction of its full height.
const BAR_FLOOR = 0.18;

/** States in which a dictation can still be cancelled. */
const CANCELLABLE: ReadonlySet<OverlayState> = new Set(["starting", "recording", "processing"]);

function RecordingOverlay() {
  const t = useT();
  const [isVisible, setIsVisible] = useState(false);
  const [state, setState] = useState<OverlayState>("starting");
  // The overlay lives in a webview that is never destroyed, so anything rendered here
  // keeps running even while the window is hidden. Rendering the content only while
  // it can be seen stops its animations from burning CPU in the background.
  const [showContent, setShowContent] = useState(false);
  const [silent, setSilent] = useState(false);
  const [engine, setEngine] = useState<string | null>(null);
  const [errorCode, setErrorCode] = useState<OverlayErrorCode>("transcription_failed");
  // Set while the worker records on a stand-in for a missing chosen mic.
  const [backupMic, setBackupMic] = useState<{ wanted: string; using: string } | null>(null);
  // When the mic last heard something (or the recording started).
  const lastSoundAt = useRef(0);
  // Latest level from the backend; the animation loop eases towards it.
  const targetLevel = useRef(0);
  const barRefs = useRef<(HTMLSpanElement | null)[]>([]);

  // The overlay is its own webview: it has to read the interface language and
  // follow later changes on its own.
  useEffect(() => {
    let stop: (() => void) | undefined;
    let cancelled = false;
    void initUiLanguage().then((unlisten) => {
      if (cancelled) unlisten();
      else stop = unlisten;
    });
    return () => {
      cancelled = true;
      stop?.();
    };
  }, []);

  useEffect(() => {
    const unlisteners: UnlistenFn[] = [];

    const setupListeners = async () => {
      unlisteners.push(
        await listen<OverlayState>("show-overlay", (event) => {
          const next = event.payload;
          if (next === "starting" || next === "recording") {
            setEngine(null);
            setSilent(false);
            lastSoundAt.current = performance.now();
            targetLevel.current = 0;
          }
          setState(next);
          setIsVisible(true);
        }),
      );

      // The mic delivers: only a session still starting moves on. A start from the
      // main window's button reaches here too, with the overlay elsewhere.
      unlisteners.push(
        await listen("overlay-mic-live", () => {
          lastSoundAt.current = performance.now();
          setState((prev) => (prev === "starting" ? "recording" : prev));
        }),
      );

      // CSS transition handles the fade-out.
      unlisteners.push(await listen("hide-overlay", () => setIsVisible(false)));

      unlisteners.push(
        await listen<number>("mic-level", (event) => {
          const value = Math.min(Math.max(event.payload, 0), 1);
          const now = performance.now();
          if (value >= SOUND_LEVEL) lastSoundAt.current = now;
          targetLevel.current = value;
          setSilent(now - lastSoundAt.current > SILENCE_HINT_MS);
        }),
      );

      unlisteners.push(await listen<string>("overlay-engine", (event) => setEngine(event.payload)));

      // Sent when the worker opens, often before any dictation: the state is kept
      // until the chosen mic is back.
      unlisteners.push(
        await listen<DeviceNotice>("audio-device", (event) => {
          const notice = event.payload;
          setBackupMic(
            notice.kind === "fallback" ? { wanted: notice.wanted, using: notice.using } : null,
          );
        }),
      );

      unlisteners.push(
        await listen<OverlayErrorCode>("overlay-error", (event) => setErrorCode(event.payload)),
      );
    };

    void setupListeners();

    return () => {
      for (const unlisten of unlisteners) unlisten();
    };
  }, []);

  // Mount the content as soon as the overlay starts fading in, and keep it mounted
  // for the whole fade-out. useLayoutEffect so the first visible frame is never an
  // empty pill.
  useLayoutEffect(() => {
    if (isVisible) {
      setShowContent(true);
      return;
    }
    const timer = setTimeout(() => setShowContent(false), FADE_OUT_MS);
    return () => clearTimeout(timer);
  }, [isVisible]);

  // Drive the meter at display rate, straight on the DOM: the level arrives at
  // 25 Hz, and a React render per frame would cost more than the bars themselves.
  const listening = showContent && state === "recording";
  useEffect(() => {
    if (!listening) return;
    let shown = 0;
    // Smoothed level now, one frame ago, two... — one entry per distance.
    const history = [0, 0, 0, 0];
    let frame = requestAnimationFrame(function tick() {
      const target = targetLevel.current;
      shown += (target - shown) * (target > shown ? ATTACK : RELEASE);
      history.pop();
      history.unshift(shown);
      barRefs.current.forEach((bar, i) => {
        if (!bar) return;
        const d = BAR_DISTANCE[i];
        const level = BAR_FLOOR + (1 - BAR_FLOOR) * Math.min(1, history[d] * BAR_GAIN[d] * 1.4);
        bar.style.transform = `scaleY(${level.toFixed(3)})`;
      });
      frame = requestAnimationFrame(tick);
    });
    return () => {
      cancelAnimationFrame(frame);
      // Hand the bars back to the stylesheet (reduced-motion resting heights).
      for (const bar of barRefs.current) bar?.style.removeProperty("transform");
    };
  }, [listening]);

  const label = (() => {
    switch (state) {
      case "starting":
        return t.overlay.starting;
      case "recording":
        if (silent) return t.overlay.noSound;
        return backupMic ? t.overlay.listeningBackup : t.overlay.listening;
      case "processing":
        return engine ? t.overlay.transcribingWith(engine) : t.overlay.processing;
      case "done":
        return t.overlay.done;
      case "cancelled":
        return t.overlay.cancelled;
      case "error":
        return t.overlay.errors[errorCode];
      case "idle":
        return t.overlay.ready;
    }
  })();

  const tone = state === "recording" && silent ? "silent" : state;

  return (
    <div className={`overlay-pill ${isVisible ? "is-shown" : ""}`} data-state={tone}>
      {showContent && (
        <>
          <StateMark state={state} />
          {(state === "starting" || state === "recording" || state === "processing") && (
            <span className="meter" aria-hidden="true">
              {BAR_DISTANCE.map((d, i) => (
                <span
                  // biome-ignore lint/suspicious/noArrayIndexKey: fixed set of bars
                  key={i}
                  ref={(el) => {
                    barRefs.current[i] = el;
                  }}
                  className="meter-bar"
                  style={{ "--d": d } as CSSProperties}
                />
              ))}
            </span>
          )}
          <span
            className="overlay-label"
            role={state === "error" ? "alert" : undefined}
            aria-live={state === "error" ? undefined : "polite"}
            title={backupMic ? t.overlay.backupMic(backupMic.wanted, backupMic.using) : undefined}
          >
            {label}
          </span>
          {CANCELLABLE.has(state) && (
            <button
              type="button"
              className="overlay-cancel"
              aria-label={t.overlay.cancel}
              title={t.overlay.cancel}
              // Never take the focus from the window being dictated into.
              tabIndex={-1}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => void commands.cancelDictation()}
            >
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <path d="M4.5 4.5l7 7M11.5 4.5l-7 7" />
              </svg>
            </button>
          )}
        </>
      )}
    </div>
  );
}

/** The left-hand light: one shape per state, so colour is never the only cue. */
function StateMark({ state }: { state: OverlayState }) {
  switch (state) {
    case "processing":
      return (
        <svg className="mark mark-icon" viewBox="0 0 24 24" aria-hidden="true">
          <path d="M13 2L3 14h9l-1 8 10-12h-9l1-8z" />
        </svg>
      );
    case "done":
      return (
        <svg className="mark mark-icon" viewBox="0 0 24 24" aria-hidden="true">
          <path d="M5 12.5l4.5 4.5L19 7.5" />
        </svg>
      );
    case "cancelled":
      return (
        <svg className="mark mark-icon" viewBox="0 0 24 24" aria-hidden="true">
          <path d="M7 7l10 10M17 7L7 17" />
        </svg>
      );
    case "error":
      return (
        <svg className="mark mark-icon" viewBox="0 0 24 24" aria-hidden="true">
          <path d="M12 7.5v6M12 17v.01" />
          <circle cx="12" cy="12" r="9.25" />
        </svg>
      );
    default:
      return <span className="mark mark-dot" aria-hidden="true" />;
  }
}

export default RecordingOverlay;
