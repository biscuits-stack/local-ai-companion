"""Local Voice Backend for AI Desktop Companion.

Provides:
- GET  /status     -> {"mic_active": bool, "bot_is_talking": bool}
- POST /toggle_mic -> {"mic_active": bool}
- POST /speak      -> {"ok": bool} (macOS `say` / cross-platform fallback, strips code blocks)
- WS   /ws         -> broadcasts server.hello, assistant.state, user.transcript
"""

from __future__ import annotations

import asyncio
import json
import os
import platform
import queue
import re
import subprocess
import threading
import time
from typing import Set

import numpy as np
import sounddevice as sd
import uvicorn
from fastapi import FastAPI, WebSocket, WebSocketDisconnect
from pydantic import BaseModel

SAMPLE_RATE = 16_000
BLOCK_SIZE = 1_600  # 100ms chunks
SPEECH_RMS_THRESHOLD = float(os.environ.get("MIC_RMS_THRESHOLD", "0.015"))
SILENCE_TIMEOUT_SEC = float(os.environ.get("MIC_SILENCE_SEC", "1.1"))
MIN_SPEECH_SEC = 0.45
MAX_UTTERANCE_SEC = 18.0
WHISPER_MODEL_NAME = os.environ.get("WHISPER_MODEL", "base")
WHISPER_LANGUAGE = os.environ.get("WHISPER_LANGUAGE", "").strip() or None  # None = auto-detect

app = FastAPI(title="Convene Local Audio Backend")


class SpeakRequest(BaseModel):
    text: str


class AudioState:
    def __init__(self) -> None:
        self.mic_active = False
        self.bot_is_talking = False
        self.clients: Set[WebSocket] = set()
        self.loop: asyncio.AbstractEventLoop | None = None
        self._lock = threading.Lock()
        self._stream: sd.InputStream | None = None
        self._audio_queue: queue.Queue[np.ndarray] = queue.Queue()
        self._whisper_model = None
        self._whisper_lock = threading.Lock()
        self._tts_proc: subprocess.Popen | None = None

    def broadcast_threadsafe(self, payload: dict) -> None:
        if self.loop is None or self.loop.is_closed():
            return
        asyncio.run_coroutine_threadsafe(self.broadcast(payload), self.loop)

    async def broadcast(self, payload: dict) -> None:
        raw = json.dumps(payload, ensure_ascii=False)
        dead: list[WebSocket] = []
        for ws in list(self.clients):
            try:
                await ws.send_text(raw)
            except Exception:
                dead.append(ws)
        for ws in dead:
            self.clients.discard(ws)

    def _get_whisper(self):
        with self._whisper_lock:
            if self._whisper_model is None:
                from faster_whisper import WhisperModel

                print(f"[Audio Backend] Loading Faster-Whisper '{WHISPER_MODEL_NAME}' (CPU int8)...")
                self._whisper_model = WhisperModel(
                    WHISPER_MODEL_NAME, device="cpu", compute_type="int8"
                )
                print("[Audio Backend] Faster-Whisper ready!")
            return self._whisper_model

    def _audio_callback(self, indata, _frames, _time_info, status) -> None:
        if status:
            print(f"[Audio Backend] Mic stream warning: {status}")
        if self.mic_active and not self.bot_is_talking:
            self._audio_queue.put(indata[:, 0].copy())

    def start_mic(self) -> bool:
        with self._lock:
            if self.mic_active:
                return True
            try:
                self._stream = sd.InputStream(
                    samplerate=SAMPLE_RATE,
                    channels=1,
                    dtype="float32",
                    blocksize=BLOCK_SIZE,
                    callback=self._audio_callback,
                )
                self._stream.start()
                self.mic_active = True
                print("[Audio Backend] Microphone LISTENING.")
                return True
            except Exception as exc:
                print(f"[Audio Backend] Failed to open microphone: {exc}")
                self._stream = None
                self.mic_active = False
                raise

    def stop_mic(self) -> None:
        with self._lock:
            self.mic_active = False
            if self._stream is not None:
                try:
                    self._stream.stop()
                    self._stream.close()
                except Exception:
                    pass
                self._stream = None
            while not self._audio_queue.empty():
                try:
                    self._audio_queue.get_nowait()
                except queue.Empty:
                    break
            print("[Audio Backend] Microphone MUTED.")

    def stt_worker(self) -> None:
        """Continuously buffers voice segments via RMS VAD and transcribes with Faster-Whisper."""
        buffer: list[np.ndarray] = []
        in_speech = False
        speech_start = 0.0
        last_voice_time = 0.0

        while True:
            try:
                chunk = self._audio_queue.get(timeout=0.2)
            except queue.Empty:
                if in_speech and (time.monotonic() - last_voice_time) >= SILENCE_TIMEOUT_SEC:
                    self._flush_utterance(buffer, speech_start)
                    buffer.clear()
                    in_speech = False
                continue

            rms = float(np.sqrt(np.mean(chunk * chunk)))
            now = time.monotonic()

            if rms >= SPEECH_RMS_THRESHOLD:
                if not in_speech:
                    in_speech = True
                    speech_start = now
                    buffer.clear()
                last_voice_time = now
                buffer.append(chunk)
            elif in_speech:
                buffer.append(chunk)
                if (now - last_voice_time) >= SILENCE_TIMEOUT_SEC or (
                    now - speech_start
                ) >= MAX_UTTERANCE_SEC:
                    self._flush_utterance(buffer, speech_start)
                    buffer.clear()
                    in_speech = False

    def _flush_utterance(self, chunks: list[np.ndarray], speech_start: float) -> None:
        if not chunks:
            return
        audio = np.concatenate(chunks)
        duration = len(audio) / SAMPLE_RATE
        if duration < MIN_SPEECH_SEC:
            return

        try:
            model = self._get_whisper()
            segments, _info = model.transcribe(
                audio,
                language=WHISPER_LANGUAGE,
                beam_size=1,
                vad_filter=True,
            )
            text = " ".join(seg.text.strip() for seg in segments).strip()
            if text:
                print(f"[STT] Transcript: {text}")
                self.broadcast_threadsafe({"type": "user.transcript", "text": text})
        except Exception as exc:
            print(f"[STT] Transcription error: {exc}")

    def speak_async(self, raw_text: str) -> None:
        clean = clean_text_for_speech(raw_text)
        if not clean:
            return
        threading.Thread(target=self._speak_blocking, args=(clean,), daemon=True).start()

    def _speak_blocking(self, text: str) -> None:
        if self._tts_proc is not None and self._tts_proc.poll() is None:
            try:
                self._tts_proc.terminate()
            except Exception:
                pass

        self.bot_is_talking = True
        self.broadcast_threadsafe(
            {"type": "assistant.state", "phase": "speaking", "emotion": "Speaking"}
        )
        try:
            if platform.system() == "Darwin":
                self._tts_proc = subprocess.Popen(["say", text])
                self._tts_proc.wait()
        except Exception as exc:
            print(f"[TTS] Speech error: {exc}")
        finally:
            self.bot_is_talking = False
            self.broadcast_threadsafe(
                {"type": "assistant.state", "phase": "idle", "emotion": "Idle"}
            )


def clean_text_for_speech(text: str) -> str:
    # Remove fenced code blocks so TTS does not read code aloud
    no_code = re.sub(r"```.*?```", " ", text, flags=re.DOTALL)
    # Remove leading emotion brackets like [happy]
    no_tags = re.sub(r"\[[A-Za-z_-]{1,20}\]", " ", no_code)
    # Remove markdown formatting markers
    no_md = re.sub(r"[`*_#>-]+", " ", no_tags)
    compact = re.sub(r"\s+", " ", no_md).strip()
    return compact[:450]


state = AudioState()


@app.on_event("startup")
async def on_startup() -> None:
    state.loop = asyncio.get_running_loop()
    threading.Thread(target=state.stt_worker, daemon=True).start()
    print("[Audio Backend] Ready on http://127.0.0.1:8000 (Whisper STT + Native TTS)")


@app.get("/status")
async def get_status() -> dict:
    return {"mic_active": state.mic_active, "bot_is_talking": state.bot_is_talking}


@app.post("/toggle_mic")
async def toggle_mic() -> dict:
    if state.mic_active:
        state.stop_mic()
    else:
        state.start_mic()
    await state.broadcast({"type": "server.hello", "mic_active": state.mic_active})
    return {"mic_active": state.mic_active}


@app.post("/speak")
async def speak(req: SpeakRequest) -> dict:
    state.speak_async(req.text)
    return {"ok": True}


@app.websocket("/ws")
async def websocket_endpoint(ws: WebSocket) -> None:
    await ws.accept()
    state.clients.add(ws)
    try:
        await ws.send_text(json.dumps({"type": "server.hello", "mic_active": state.mic_active}))
        while True:
            await ws.receive_text()
    except WebSocketDisconnect:
        pass
    except Exception:
        pass
    finally:
        state.clients.discard(ws)


if __name__ == "__main__":
    host = os.environ.get("AUDIO_BACKEND_HOST", "127.0.0.1")
    port = int(os.environ.get("AUDIO_BACKEND_PORT", "8000"))
    uvicorn.run(app, host=host, port=port, log_level="warning")
