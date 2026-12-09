import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { initUiLanguage, useT } from "@/i18n";

type OverlayState = "idle" | "recording" | "processing" | "error";

/** Codes sent by the backend with `overlay-error` (session_feedback.rs). */
type OverlayErrorCode =
  | "no_audio"
  | "mic_failed"
  | "model_missing"
  | "timeout"
  | "transcription_failed"
  | "typing_failed";

// Length of the fade-out. Must stay in sync with two other places, because all three
// describe the same animation: the `transition: opacity` in src/styles/overlay.css,
// and the delay before `window.hide()` in hide_overlay_animated (src-tauri/src/lib.rs).
const FADE_OUT_MS = 300;

// Level (0..1, from the backend's dB meter) above which the mic counts as hearing
// something, and how long it may stay below before the overlay says so.
const SOUND_LEVEL = 0.08;
const SILENCE_HINT_MS = 1500;

// Relative height of each meter bar: the middle one reacts the most.
const BAR_GAIN = [0.55, 0.8, 1, 0.8, 0.55] as const;
const BAR_MIN_PX = 4;
const BAR_MAX_PX = 18;

function RecordingOverlay() {
  const t = useT();
  const [isVisible, setIsVisible] = useState(false);
  const [state, setState] = useState<OverlayState>("recording");
  // The overlay lives in a webview that is never destroyed, so anything rendered here
  // keeps running even while the window is hidden — and every state below animates on
  // an `infinite` keyframe. Rendering the content only while it can actually be seen
  // is what stops those animations from burning CPU in the background from boot.
  const [showContent, setShowContent] = useState(false);
  const [level, setLevel] = useState(0);
  const [silent, setSilent] = useState(false);
  const [engine, setEngine] = useState<string | null>(null);
  const [errorCode, setErrorCode] = useState<OverlayErrorCode>("transcription_failed");
  // When the mic last heard something (or the recording started).
  const lastSoundAt = useRef(0);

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
      // show-overlay: update state + trigger fade-in
      // Force repaint on state change to clear WebKitGTK transparent buffer
      const unlistenShow = await listen<string>("show-overlay", (event) => {
        const newState = event.payload as OverlayState;
        if (newState === "recording") {
          setEngine(null);
          lastSoundAt.current = performance.now();
          setLevel(0);
          setSilent(false);
        }
        setState((prev) => {
          if (prev !== newState && prev !== "idle") {
            // Briefly hide to force WebKitGTK to clear the old frame
            setIsVisible(false);
            requestAnimationFrame(() => {
              requestAnimationFrame(() => {
                setIsVisible(true);
              });
            });
          } else {
            setIsVisible(true);
          }
          return newState;
        });
      });
      unlisteners.push(unlistenShow);

      // hide-overlay: trigger fade-out (CSS transition handles the animation)
      const unlistenHide = await listen("hide-overlay", () => {
        setIsVisible(false);
      });
      unlisteners.push(unlistenHide);

      const unlistenLevel = await listen<number>("mic-level", (event) => {
        const value = Math.min(Math.max(event.payload, 0), 1);
        const now = performance.now();
        if (value >= SOUND_LEVEL) lastSoundAt.current = now;
        setLevel(value);
        setSilent(now - lastSoundAt.current > SILENCE_HINT_MS);
      });
      unlisteners.push(unlistenLevel);

      const unlistenEngine = await listen<string>("overlay-engine", (event) => {
        setEngine(event.payload);
      });
      unlisteners.push(unlistenEngine);

      const unlistenError = await listen<OverlayErrorCode>("overlay-error", (event) => {
        setErrorCode(event.payload);
      });
      unlisteners.push(unlistenError);
    };

    setupListeners();

    return () => {
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, []);

  // Mount the content as soon as the overlay starts fading in, and keep it mounted
  // for the whole fade-out — unmounting on the first hidden frame would leave the
  // window blank for 300ms instead of fading it. The brief `isVisible` dip in the
  // WebKitGTK repaint trick above cancels its own pending timer on the next frame.
  // useLayoutEffect on purpose: with a plain effect the browser can paint the frame
  // where the container is already fading in but the content has not mounted yet,
  // which shows as an empty box for one frame at the start of every dictation.
  useLayoutEffect(() => {
    if (isVisible) {
      setShowContent(true);
      return;
    }
    const timer = setTimeout(() => setShowContent(false), FADE_OUT_MS);
    return () => clearTimeout(timer);
  }, [isVisible]);

  return (
    <div className={`overlay-container ${isVisible ? "fade-in" : ""}`}>
      {showContent && (
        <>
          {/* Idle State */}
          {state === "idle" && (
            <>
              <div className="dot dot-green" />
              <span className="overlay-text">{t.overlay.ready}</span>
            </>
          )}

          {/* Recording State */}
          {state === "recording" && (
            <>
              <div className="dot dot-red dot-pulse" />
              <div className="bars-container" aria-hidden="true">
                {BAR_GAIN.map((gain, i) => (
                  <div
                    // biome-ignore lint/suspicious/noArrayIndexKey: fixed set of bars
                    key={i}
                    className="bar bar-red bar-level"
                    style={{ height: `${BAR_MIN_PX + (BAR_MAX_PX - BAR_MIN_PX) * level * gain}px` }}
                  />
                ))}
              </div>
              <span className="overlay-text text-red" aria-live="polite">
                {silent ? t.overlay.noSound : t.overlay.listening}
              </span>
            </>
          )}

          {/* Processing State */}
          {state === "processing" && (
            <>
              <svg
                className="icon-zap"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                role="img"
                aria-label={t.overlay.processing}
              >
                <path d="M13 2L3 14h9l-1 8 10-12h-9l1-8z" />
              </svg>
              <div className="bars-container">
                <div className="bar bar-amber overlay-shimmer" style={{ animationDelay: "0s" }} />
                <div
                  className="bar bar-amber overlay-shimmer"
                  style={{ animationDelay: "0.15s" }}
                />
                <div className="bar bar-amber overlay-shimmer" style={{ animationDelay: "0.3s" }} />
                <div
                  className="bar bar-amber overlay-shimmer"
                  style={{ animationDelay: "0.45s" }}
                />
                <div className="bar bar-amber overlay-shimmer" style={{ animationDelay: "0.6s" }} />
              </div>
              <span className="overlay-text text-amber">
                {engine ? t.overlay.transcribingWith(engine) : t.overlay.processing}
              </span>
            </>
          )}

          {/* Error State: what failed and what to do, then the backend fades it out */}
          {state === "error" && (
            <>
              <div className="dot dot-red" />
              <span className="overlay-text overlay-error text-red" role="alert">
                {t.overlay.errors[errorCode]}
              </span>
            </>
          )}
        </>
      )}
    </div>
  );
}

export default RecordingOverlay;
