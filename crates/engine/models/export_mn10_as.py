#!/usr/bin/env python
"""Export EfficientAT mn10_as to ONNX with the mel frontend inside the graph.

The exported graph takes a raw float32 waveform of shape (batch, samples) at
32 kHz and returns

  features: (batch, 960)  penultimate pooled features, before the classifier
  logits:   (batch, 527)  AudioSet logits (pre-sigmoid)

It also writes the parity reference `tests/fixtures/embedding_reference.npy`
(shape (2, 960), float32, L2-normalized) for two fixture clips using the same
preprocessing the Rust side applies: mono, 32 kHz, first two seconds,
zero-padded. See EXPORT.md for the exact commands and package versions.

The mel frontend is a hand-unrolled, numerically identical copy of
EfficientAT's `AugmentMelSTFT` in eval mode: pre-emphasis, a centred (reflect
padded) STFT expressed as a strided conv1d with a fixed DFT basis, a Kaldi mel
filter bank matrix, log, and the (x + 4.5) / 5 normalisation. Doing the STFT
as a convolution keeps the graph on plain ONNX operators (no STFT op) so it
runs on every onnxruntime execution provider.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import sys
import wave

import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F

SR = 32_000
N_MELS = 128
N_FFT = 1024
WIN_LENGTH = 800
HOP = 320
FMIN = 0.0
FMAX = 15_000.0  # AugmentMelSTFT default: sr // 2 - fmax_aug_range // 2
WINDOW_SECS = 2.0
WINDOW_SAMPLES = int(SR * WINDOW_SECS)
FEATURE_DIM = 960
NUM_CLASSES = 527


class Mn10AsWaveform(nn.Module):
    """Waveform -> (features, logits) with the eval-mode mel frontend baked in."""

    def __init__(self, model: nn.Module, mel: nn.Module):
        super().__init__()
        self.model = model
        # Pre-emphasis kernel [-0.97, 1] as in AugmentMelSTFT.
        self.register_buffer("preemphasis", mel.preemphasis_coefficient.clone())
        # torch.stft pads a window shorter than n_fft symmetrically with zeros.
        window = torch.zeros(N_FFT)
        left = (N_FFT - WIN_LENGTH) // 2
        window[left : left + WIN_LENGTH] = mel.window
        n_bins = N_FFT // 2 + 1
        n = torch.arange(N_FFT, dtype=torch.float64)
        k = torch.arange(n_bins, dtype=torch.float64)
        angle = 2.0 * torch.pi * k[:, None] * n[None, :] / N_FFT
        basis = torch.cat([torch.cos(angle), -torch.sin(angle)], dim=0)  # (2 * n_bins, n_fft)
        basis = basis * window.to(torch.float64)[None, :]
        self.register_buffer("dft", basis.to(torch.float32).unsqueeze(1))  # (2 * n_bins, 1, n_fft)
        import torchaudio

        mel_basis, _ = torchaudio.compliance.kaldi.get_mel_banks(
            N_MELS, N_FFT, SR, FMIN, FMAX, vtln_low=100.0, vtln_high=-500.0, vtln_warp_factor=1.0
        )
        mel_basis = F.pad(mel_basis, (0, 1), mode="constant", value=0)  # (n_mels, n_bins)
        self.register_buffer("mel_basis", mel_basis.to(torch.float32))
        self.n_bins = n_bins

    def melspec(self, wave: torch.Tensor) -> torch.Tensor:
        x = F.conv1d(wave.unsqueeze(1), self.preemphasis)  # (B, 1, T - 1)
        x = F.pad(x, (N_FFT // 2, N_FFT // 2), mode="reflect")  # center=True
        spec = F.conv1d(x, self.dft, stride=HOP)  # (B, 2 * n_bins, frames)
        re, im = spec[:, : self.n_bins], spec[:, self.n_bins :]
        power = re * re + im * im
        mel = torch.matmul(self.mel_basis, power)  # (B, n_mels, frames)
        mel = (mel + 0.00001).log()
        return (mel + 4.5) / 5.0

    def forward(self, wave: torch.Tensor):
        spec = self.melspec(wave).unsqueeze(1)  # (B, 1, n_mels, frames)
        x = self.model.features(spec)
        features = F.adaptive_avg_pool2d(x, (1, 1)).flatten(1)
        logits = self.model.classifier(x)
        return features, logits


def read_wav_mono(path: str) -> tuple[np.ndarray, int]:
    """Reads a 16-bit PCM WAV (any channel count) to float32 mono in [-1, 1]."""
    with wave.open(path, "rb") as w:
        assert w.getsampwidth() == 2, f"{path}: only 16-bit PCM WAV is supported"
        rate = w.getframerate()
        channels = w.getnchannels()
        frames = w.readframes(w.getnframes())
    data = np.frombuffer(frames, dtype="<i2").astype(np.float32) / 32768.0
    data = data.reshape(-1, channels).mean(axis=1)
    return data, rate


def write_wav_mono_16(path: str, samples: np.ndarray, rate: int) -> None:
    pcm = np.clip(np.round(samples * 32767.0), -32768, 32767).astype("<i2")
    with wave.open(path, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(pcm.tobytes())


def prepare_window(samples: np.ndarray, rate: int) -> np.ndarray:
    """Mono -> 32 kHz -> first two seconds, zero padded. Matches the Rust side."""
    if rate != SR:
        import torchaudio

        samples = (
            torchaudio.functional.resample(torch.from_numpy(samples.copy()), rate, SR).numpy()
        )
    out = np.zeros(WINDOW_SAMPLES, dtype=np.float32)
    n = min(len(samples), WINDOW_SAMPLES)
    out[:n] = samples[:n]
    return out


def synth_tone_noise(path: str) -> None:
    """2 s at 32 kHz: 440 Hz tone (amplitude 0.4) plus white noise (amplitude 0.1)."""
    rng = np.random.default_rng(20250914)
    t = np.arange(WINDOW_SAMPLES, dtype=np.float64) / SR
    tone = 0.4 * np.sin(2.0 * np.pi * 440.0 * t)
    noise = 0.1 * rng.uniform(-1.0, 1.0, WINDOW_SAMPLES)
    write_wav_mono_16(path, (tone + noise).astype(np.float32), SR)


def sha256(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def main() -> int:
    here = os.path.dirname(os.path.abspath(__file__))
    engine = os.path.dirname(here)
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--efficientat", required=True, help="path to a clone of github.com/fschmid56/EfficientAT")
    ap.add_argument("--out", default=os.path.join(here, "mn10_as.onnx"))
    ap.add_argument("--fixtures", default=os.path.join(engine, "tests", "fixtures"))
    ap.add_argument("--opset", type=int, default=17)
    ap.add_argument("--tolerance", type=float, default=1e-4)
    args = ap.parse_args()
    # Resolve before the chdir below so relative --out/--fixtures keep working.
    args.out = os.path.abspath(args.out)
    args.fixtures = os.path.abspath(args.fixtures)

    torch.manual_seed(0)
    torch.set_num_threads(1)
    sys.path.insert(0, os.path.abspath(args.efficientat))
    os.chdir(os.path.abspath(args.efficientat))  # pretrained weights download into ./resources
    from models.mn.model import get_model
    from models.preprocess import AugmentMelSTFT

    model = get_model(width_mult=1.0, pretrained_name="mn10_as", num_classes=NUM_CLASSES, head_type="mlp")
    model.eval()
    mel = AugmentMelSTFT(n_mels=N_MELS, sr=SR, win_length=WIN_LENGTH, hopsize=HOP, n_fft=N_FFT, freqm=0, timem=0)
    mel.eval()
    wrapper = Mn10AsWaveform(model, mel).eval()

    # Fixture clips.
    clip_wav = os.path.join(args.fixtures, "clip.wav")
    tone_wav = os.path.join(args.fixtures, "clip_tone_noise.wav")
    if not os.path.exists(tone_wav):
        synth_tone_noise(tone_wav)
    windows = [prepare_window(*read_wav_mono(p)) for p in (clip_wav, tone_wav)]
    batch = torch.from_numpy(np.stack(windows))

    with torch.no_grad():
        # 1. The wrapper must reproduce the upstream pipeline exactly.
        ref_spec = mel(batch)
        ref_logits, ref_features = model(ref_spec.unsqueeze(1))
        features, logits = wrapper(batch)
        d_feat = (features - ref_features).abs().max().item()
        d_log = (logits - ref_logits).abs().max().item()
        print(f"wrapper vs upstream pipeline: max|d features| {d_feat:.3e}, max|d logits| {d_log:.3e}")
        assert d_feat < args.tolerance and d_log < args.tolerance, "wrapper drifts from upstream"
        assert features.shape == (2, FEATURE_DIM) and logits.shape == (2, NUM_CLASSES)

        # 2. Export.
        dummy = torch.zeros(1, WINDOW_SAMPLES)
        torch.onnx.export(
            wrapper,
            (dummy,),
            args.out,
            opset_version=args.opset,
            input_names=["waveform"],
            output_names=["features", "logits"],
            dynamic_axes={"waveform": {0: "batch", 1: "samples"}, "features": {0: "batch"}, "logits": {0: "batch"}},
            do_constant_folding=True,
            dynamo=False,
        )

    import onnx
    import onnxruntime as ort

    onnx.checker.check_model(onnx.load(args.out))
    so = ort.SessionOptions()
    so.intra_op_num_threads = 1
    sess = ort.InferenceSession(args.out, so, providers=["CPUExecutionProvider"])
    # 3. ONNX vs PyTorch, batched and one clip at a time (dynamic batch axis).
    o_feat, o_log = sess.run(["features", "logits"], {"waveform": batch.numpy()})
    d_feat = np.abs(o_feat - features.numpy()).max()
    d_log = np.abs(o_log - logits.numpy()).max()
    print(f"onnxruntime vs torch (batch of 2): max|d features| {d_feat:.3e}, max|d logits| {d_log:.3e}")
    assert d_feat < args.tolerance and d_log < args.tolerance, "ONNX output drifts from PyTorch"
    for i, w in enumerate(windows):
        f1, _ = sess.run(["features", "logits"], {"waveform": w[None, :]})
        d = np.abs(f1[0] - features.numpy()[i]).max()
        print(f"onnxruntime single clip {i}: max|d features| {d:.3e}")
        assert d < args.tolerance
    # Dynamic length axis: a one-second input must run.
    sess.run(["features"], {"waveform": np.zeros((1, SR), dtype=np.float32)})

    # 4. Reference vectors (L2-normalized, from PyTorch).
    feats = features.numpy().astype(np.float32)
    feats = feats / np.linalg.norm(feats, axis=1, keepdims=True)
    ref_path = os.path.join(args.fixtures, "embedding_reference.npy")
    np.save(ref_path, feats)

    try:
        from helpers.utils import labels
    except Exception:  # pragma: no cover
        labels = None
    for i, name in enumerate(("clip.wav", "clip_tone_noise.wav")):
        top = np.argsort(-o_log[i])[:3]
        pretty = [(int(j), float(o_log[i][j]), labels[j] if labels else "?") for j in top]
        print(f"top-3 AudioSet logits for {name}: {pretty}")

    size = os.path.getsize(args.out)
    print(f"wrote {args.out} ({size / 1e6:.1f} MB), sha256 {sha256(args.out)}")
    print(f"wrote {ref_path} shape {feats.shape} {feats.dtype}")
    print(
        "versions:",
        f"torch {torch.__version__}, onnx {onnx.__version__}, onnxruntime {ort.__version__}, numpy {np.__version__}, opset {args.opset}",
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
