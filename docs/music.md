# Music visualization

Music visualization is a transport-independent `Frame` source. It combines two
separate Linux interfaces because MPRIS intentionally carries playback control
and metadata, not decoded PCM samples.

```text
MPRIS / D-Bus ──> title, artist, state, duration, position ─┐
                                                           ├─> MusicVisualizer ─> Frame
PipeWire-Pulse ─> @DEFAULT_MONITOR@ PCM ─> FFT spectrum ───┘
```

## Metadata

The background MPRIS adapter discovers the most likely active player and polls
its `org.mpris.MediaPlayer2.Player` properties. The position is extrapolated
between polls only while the state is `Playing`, then clamped to the reported
`mpris:length` duration.

Reference: <https://specifications.freedesktop.org/mpris-spec/latest/Player_Interface.html>

## Spectrum

`parec` captures stereo 48 kHz `float32le` samples from
`@DEFAULT_MONITOR@`. Stereo is mixed to mono, a Hann window is applied, and a
2048-point FFT is evaluated every 1024 input frames. The displayed 48 bands are
logarithmically spaced from 35 Hz to 18 kHz with fast attack and slower release
smoothing.

MPRIS does not expose this audio data. A working PipeWire-Pulse or PulseAudio
compatibility server and `parec` in `PATH` are required for the spectrum; the
metadata display can still operate if capture is unavailable.

Reference: <https://man.archlinux.org/man/parec.1.en>

## Binary text

Track and artist text is rasterized directly into the 640×400 binary frame.
The renderer uses the same CJK font discovery as Terminal, including Noto CJK
and `ELTERM_CJK_FONT`, so Japanese metadata does not depend on the built-in
Latin-only bitmap font.
