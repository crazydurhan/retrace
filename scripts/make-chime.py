"""Makes the sounds of Retrace's notifications. Needs NumPy.

chime.wav, for a saved clip: three struck notes. The melody goes back a fourth and returns to where
it started. A short burst of tape noise runs from right to left under them, like the beam of the
corner notification.

alert.wav, for a problem: two lower notes on the same bars that fall and do not return.
"""

import wave
from pathlib import Path

import numpy as np

RATE = 48_000
ASSETS = Path(__file__).parent.parent / "crates/retrace-engine/assets"
rng = np.random.default_rng(7)
mix = np.zeros((int(RATE * 0.95), 2))


def pan(mono, position):
    """Equal power, -1 is left and 1 is right. Position may change over time."""
    angle = (np.asarray(position) + 1) * np.pi / 4
    return np.stack([mono * np.cos(angle), mono * np.sin(angle)], axis=1)


def add(at, stereo):
    start = int(at * RATE)
    end = min(start + len(stereo), len(mix))
    mix[start:end] += stereo[: end - start]


def struck(freq, ring, level):
    """A wooden bar over a soft reed: quick bright partials and a round body."""
    t = np.arange(int(RATE * 0.8)) / RATE
    # The pitch settles like a tape reaching speed.
    phase = 2 * np.pi * freq * (t - 0.018 * 0.012 * np.exp(-t / 0.012))
    body = np.sin(phase) * np.exp(-t / ring)
    warm = 0.30 * np.sin(phase / 2) * np.exp(-t / (ring * 0.6))
    second = 0.22 * np.sin(phase * 2) * np.exp(-t / (ring * 0.45))
    wood = 0.34 * np.sin(phase * 3.93) * np.exp(-t / 0.028)
    tick = 0.16 * np.sin(phase * 9.2) * np.exp(-t / 0.007)
    attack = 1 - np.exp(-t / 0.0012)
    return level * attack * (body + warm + second + wood + tick)


def tape(seconds, level):
    """Band of noise that falls in pitch."""
    n = int(RATE * seconds)
    t = np.arange(n) / n
    noise = rng.standard_normal(n)
    low = band = 0.0
    out = np.empty(n)
    for i in range(n):
        f = 2 * np.sin(np.pi * (5200 * (900 / 5200) ** t[i]) / RATE)
        low += f * band
        band += f * (noise[i] - low - 0.7 * band)
        out[i] = band
    return level * out * np.sin(np.pi * np.sqrt(t)) ** 2


def finish(name):
    """Adds a small, dark room and writes the file."""
    global mix
    t = np.arange(int(RATE * 0.22)) / RATE
    room = rng.standard_normal((len(t), 2)) * np.exp(-t / 0.05)[:, None]
    smooth = np.hanning(25)
    smooth /= smooth.sum()
    for c in range(2):
        tail = np.convolve(room[:, c], smooth, "same")
        tail /= np.sqrt((tail**2).sum())
        mix[:, c] += 0.16 * np.convolve(mix[:, c], tail)[: len(mix)]

    fade = int(RATE * 0.15)
    mix[-fade:] *= np.linspace(1, 0, fade)[:, None] ** 2
    mix *= 10 ** (-5 / 20) / np.abs(mix).max()

    with wave.open(str(ASSETS / name), "wb") as f:
        f.setnchannels(2)
        f.setsampwidth(2)
        f.setframerate(RATE)
        f.writeframes((mix * 32767).round().astype("<i2").tobytes())
    mix = np.zeros((int(RATE * 0.75), 2))


sweep = tape(0.17, 0.075)
add(0.0, pan(sweep, np.linspace(0.8, -0.8, len(sweep))))
add(0.012, pan(struck(783.99, 0.075, 0.62), 0.30))  # G5
add(0.112, pan(struck(587.33, 0.085, 0.66), -0.30))  # D5
add(0.226, pan(struck(783.99, 0.190, 0.80), 0.0))  # G5
add(0.226, pan(struck(1174.66, 0.130, 0.20), 0.0))  # D6, quietly on top
finish("chime.wav")

add(0.0, pan(struck(392.00, 0.080, 0.70), 0.25))  # G4
add(0.150, pan(struck(277.18, 0.170, 0.85), -0.25))  # C sharp 4, a tritone below
finish("alert.wav")
