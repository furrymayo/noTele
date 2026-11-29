#!/usr/bin/env bash
# Contact sheet: 6 frames evenly spread over a spike output, 3x2 grid, 480 px
# wide each. Usage: bash spike/contact-sheet.sh OUT.mov SHEET.png
set -euo pipefail
in=${1:?input clip}
out=${2:?output png}
n=$(ffprobe -v error -count_packets -select_streams v:0 -show_entries stream=nb_read_packets -of csv=p=0 "$in")
sel=""
for k in 0 1 2 3 4 5; do
  f=$(( (n - 1) * k / 5 ))
  sel="${sel:+$sel+}eq(n\,$f)"
done
ffmpeg -hide_banner -loglevel error -y -i "$in" \
  -vf "select='$sel',scale=400:-2:flags=lanczos,format=rgb24,tile=3x2:padding=4:color=black" \
  -frames:v 1 -fps_mode passthrough "$out"
ls -l "$out"
