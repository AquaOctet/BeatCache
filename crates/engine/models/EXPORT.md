# mn10_as.onnx — export record (U6, KTD3)

`mn10_as.onnx` is EfficientAT's **mn10_as** (MobileNetV3, width 1.0, trained on
AudioSet, mAP 0.471) with the mel-spectrogram frontend baked into the graph.
It is stored in git LFS (`.gitattributes`), loaded by
`crates/engine/src/analyze/embedding.rs` through the `ort` crate.

| item | value |
|------|-------|
| file | `crates/engine/models/mn10_as.onnx` |
| size | 24,021,211 bytes (24.0 MB) |
| SHA-256 | `b5c7e5c3399a3b5c8b79de55d4bcbbe41312467d9f12879cb03a4fd7b2b055ad` |
| ONNX opset | 17 (default domain only; no STFT op, see below) |
| input | `waveform`: float32 `(batch, samples)`, raw mono audio at 32 kHz, dynamic batch and length |
| outputs | `features`: float32 `(batch, 960)` penultimate pooled features (before the classifier, **not** normalized); `logits`: float32 `(batch, 527)` AudioSet logits (pre-sigmoid) |
| licence | model weights and code: MIT (Florian Schmid, github.com/fschmid56/EfficientAT) |

## Source

- EfficientAT repository: https://github.com/fschmid56/EfficientAT at commit
  `a425fdce92572e602a1d5634799bd9f1f2efa806`.
- Pretrained weights: `mn10_as_mAP_471.pt` from
  https://github.com/fschmid56/EfficientAT/releases/download/v0.0.1/mn10_as_mAP_471.pt
  (downloaded by `get_model(pretrained_name="mn10_as")` into `resources/`),
  SHA-256 `0bd7dc2443af498c289a2e739f02ebb515d6aa3fd3ab9db539c86123ae368a4e`.
- Model construction: `get_model(width_mult=1.0, pretrained_name="mn10_as",
  num_classes=527, head_type="mlp")` with the repository defaults
  (`strides=(2, 2, 2, 2)`, `se_dims="c"`, no reduced tail, no dilation).

## Frontend baked into the graph

EfficientAT's `AugmentMelSTFT` in eval mode (no masking, no fmin/fmax jitter):
32 kHz, pre-emphasis `[-0.97, 1]`, centred STFT with `n_fft=1024`,
`win_length=800` (Hann, symmetric, zero-padded to 1024 the way `torch.stft`
does), `hop=320`, reflect padding of 512 samples on each side, power spectrum,
Kaldi mel filter bank (`torchaudio.compliance.kaldi.get_mel_banks`, 128 mels,
fmin 0 Hz, fmax 15000 Hz, padded with one zero column), `log(mel + 1e-5)`,
then `(x + 4.5) / 5`.

The STFT is expressed as a strided `Conv` with a fixed windowed DFT basis
(1026 × 1 × 1024 kernel) instead of the ONNX `STFT` operator, so the graph only
uses operators every onnxruntime CPU build supports. The export script checks
the wrapper against the upstream `AugmentMelSTFT -> model` pipeline before
exporting (max |Δ features| 2.3e-6, max |Δ logits| 2.9e-5 on the fixtures).

The penultimate feature vector is `adaptive_avg_pool2d(features_conv, 1)`
flattened, taken **before** the MLP classifier; this is exactly the second
return value of the upstream `MN.forward`. The Rust side L2-normalizes it.

## Exact commands

Run from any directory; paths below assume the repository root. A Python
virtual environment with the package versions listed further down is required
(`torchvision` is only imported for `ConvNormActivation`).

```sh
python -m venv venv-export
venv-export/bin/pip install torch==2.8.0 torchaudio==2.8.0 torchvision==0.23.0 \
    onnx==1.19.1 onnxruntime==1.19.2 numpy==2.0.2
git clone https://github.com/fschmid56/EfficientAT.git
git -C EfficientAT checkout a425fdce92572e602a1d5634799bd9f1f2efa806
venv-export/bin/python crates/engine/models/export_mn10_as.py --efficientat ./EfficientAT
shasum -a 256 crates/engine/models/mn10_as.onnx
```

The script

1. builds the model and the eval-mode mel frontend and wraps them;
2. synthesizes `crates/engine/tests/fixtures/clip_tone_noise.wav` if absent
   (2 s at 32 kHz, 440 Hz sine amplitude 0.4 plus uniform white noise
   amplitude 0.1, `numpy.random.default_rng(20250914)`, 16-bit PCM);
3. checks the wrapper against the upstream pipeline (tolerance 1e-4);
4. exports with `torch.onnx.export(..., opset_version=17, dynamo=False,
   do_constant_folding=True, dynamic_axes={waveform: {0: batch, 1: samples},
   features: {0: batch}, logits: {0: batch}})`;
5. runs `onnx.checker`, then compares onnxruntime (CPU, one intra-op thread)
   against PyTorch on the batch of two fixtures and on each clip alone
   (measured: max |Δ features| 2.7e-6, max |Δ logits| 4.8e-5), and runs a
   one-second input to exercise the dynamic length axis;
6. writes `crates/engine/tests/fixtures/embedding_reference.npy`, shape
   `(2, 960)` float32, L2-normalized PyTorch features for row 0 `clip.wav` and
   row 1 `clip_tone_noise.wav`;
7. prints the top-3 AudioSet labels per clip and the checksum.

## Reference preprocessing (what the parity test compares)

Both sides apply: mono (channel average), resample to 32 kHz, take the first
two seconds (64,000 samples), zero-pad shorter clips.

- Python: WAV read with the standard `wave` module (16-bit PCM → float32 /
  32768). `clip.wav` is 44.1 kHz, so it is resampled with
  `torchaudio.functional.resample(x, 44100, 32000)` (default windowed-sinc,
  `lowpass_filter_width=6`, deterministic). `clip_tone_noise.wav` is already
  32 kHz and is not resampled.
- Rust: `analyze::decode_mono` then `analyze::resample` (`rubato`
  `FftFixedIn`, chunk 1024, 2 sub-chunks).

The two resamplers differ slightly, which is why row 0 measures a cosine
distance of about 6.2e-5 (max |Δ| 1.9e-3 per component) against the reference,
inside the 1e-4 budget but with limited margin; row 1 (native 32 kHz, no
resampling on either side) measures about 1e-13. If a platform ever pushes row
0 over the budget, the documented fallback is to add a 32 kHz copy of
`clip.wav` written by the export script and point row 0 at it, so resampling
is no longer part of the parity test.

## Package versions used

| package | version |
|---------|---------|
| Python | 3.9.6 (venv, macOS arm64) |
| torch | 2.8.0 |
| torchaudio | 2.8.0 |
| torchvision | 0.23.0 |
| onnx | 1.19.1 |
| onnxruntime (Python, verification only) | 1.19.2 |
| numpy | 2.0.2 |

Rust side: `ort = "=2.0.0-rc.13"` (MIT OR Apache-2.0), features
`std, download-binaries, tls-native, copy-dylibs, api-27`, which links the
prebuilt ONNX Runtime 1.28 that `ort-sys` downloads at build time.

## Runtime linking: `download-binaries` versus `load-dynamic`

`download-binaries` is the development default: `ort-sys`'s build script
fetches a prebuilt, statically linked ONNX Runtime for the host target, so
`cargo test` works without any system setup. For shipping, the alternative is
the `load-dynamic` feature: the engine then links nothing at build time and
loads `libonnxruntime.{dylib,so}` / `onnxruntime.dll` at runtime from the path
in `ORT_DYLIB_PATH` (or via `ort::init_from(path)`), which lets the app bundle
its own ONNX Runtime and keeps build machines offline. Switching is a
`Cargo.toml` feature change only; `embedding.rs` does not care.

Licence note: with `download-binaries` the build script depends on `ureq`,
whose `native-tls` feature bundles `webpki-root-certs` (CDLA-Permissive-2.0).
It is build-only, never linked into the engine, and unused at runtime (the
download verifies against the platform trust store); `deny.toml` carries a
scoped exception for that single crate.

## Regenerating

Re-run the commands above. Any change to the frontend constants, the opset,
or the weights changes the checksum and must be reflected in this file, in
`embedding_reference.npy`, and in `tests/embedding.rs` if shapes change.
