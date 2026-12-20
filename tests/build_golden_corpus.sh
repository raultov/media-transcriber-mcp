#!/bin/sh
# Builds the local corpus used by tests/e2e_transcribe.rs.
#
#   tests/build_golden_corpus.sh SOURCE_MEDIA OUT_DIR [START_SECS]
#
# SOURCE_MEDIA is any file with continuous speech, ideally Spanish technical
# speech; the clips are cut from it starting at START_SECS (default 600). Keep
# OUT_DIR out of the repository: real recordings are rarely redistributable.
# MANIFEST.txt records the source and the exact PCM each golden comes from.
set -eu

if [ $# -lt 2 ]; then
  echo "usage: $0 SOURCE_MEDIA OUT_DIR [START_SECS]" >&2
  exit 2
fi
src=$1
out=$2
start=${3:-600}
mkdir -p "$out"

# 16 kHz mono 16-bit PCM, the format the server converts every input to.
# -bitexact keeps the ffmpeg version out of the WAV header, so the hashes only
# change when the samples do.
to_wav() {
  dest=$1
  shift
  ffmpeg -nostdin -loglevel error -y "$@" -ar 16000 -ac 1 -c:a pcm_s16le -bitexact "$dest"
}
silence="anullsrc=r=16000:cl=mono"
mono="aresample=16000,aformat=sample_fmts=s16:channel_layouts=mono"

for secs in 5 15 30; do
  to_wav "$out/speech_${secs}s.wav" -ss "$start" -t "$secs" -i "$src"
done
to_wav "$out/long_5min.wav" -ss "$((start + 120))" -t 300 -i "$src"
to_wav "$out/silence_10s.wav" -f lavfi -t 10 -i "$silence"
# Speech, 6 s of silence, speech, 4 s of silence: VAD has to cut the pauses
# out and map the timestamps back to the original audio.
to_wav "$out/pauses.wav" \
  -ss "$start" -t 8 -i "$src" \
  -f lavfi -t 6 -i "$silence" \
  -ss "$((start + 60))" -t 8 -i "$src" \
  -f lavfi -t 4 -i "$silence" \
  -filter_complex "[0:a]$mono[a0];[1:a]$mono[a1];[2:a]$mono[a2];[3:a]$mono[a3];[a0][a1][a2][a3]concat=n=4:v=0:a=1"

if command -v sha256sum >/dev/null 2>&1; then
  hash() { sha256sum "$@"; }
else
  hash() { shasum -a 256 "$@"; }
fi
{
  echo "source: $(basename "$src")"
  echo "source sha256: $(hash "$src" | cut -d' ' -f1)"
  echo "start: ${start}s"
  echo "ffmpeg: $(ffmpeg -version | head -n 1)"
  echo
  (cd "$out" && hash ./*.wav)
} >"$out/MANIFEST.txt"
cat "$out/MANIFEST.txt"
