#!/bin/bash
# sheet.sh OUT.jpg COLUMNS IMAGE...   tile stills for review
set -eu
out=$1; cols=$2; shift 2
args=(); for f in "$@"; do args+=(-i "$f"); done
n=$#; rows=$(( (n + cols - 1) / cols ))
filter=""; for ((i=0;i<n;i++)); do filter+="[$i:v]scale=${W:-640}:-2[a$i];"; done
layout=""; for ((i=0;i<n;i++)); do c=$((i%cols)); r=$((i/cols)); x=0; y=0
  for ((k=0;k<c;k++)); do x="$x+w0"; done; for ((k=0;k<r;k++)); do y="$y+h0"; done
  layout+="${layout:+|}$x""_$y"; done
for ((i=0;i<n;i++)); do filter+="[a$i]"; done
if ((n==1)); then ffmpeg -y -loglevel error "${args[@]}" -vf "scale=${W:-640}:-2" "$out"; else
ffmpeg -y -loglevel error "${args[@]}" -filter_complex "${filter}xstack=inputs=$n:layout=$layout:fill=black" -frames:v 1 -q:v 3 "$out"; fi
