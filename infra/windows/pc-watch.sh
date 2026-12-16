#!/bin/bash
# On a Windows model PC whose gateway runs on another computer: prints how the PC is, a line
# every 5 seconds, for as long as the SSH session lives. It changes nothing.
#   machine: system | processor | threads | RAM in kB | free RAM in kB  (every 15 seconds)
#   card, memory in MiB, used, load in %, person or nobody, paused or free
n=0 who=nobody
nvidia-smi --query-gpu=name,memory.total,memory.used,utilization.gpu --format=csv,noheader,nounits -l 5 |
  while read -r card; do
    if [ $((n++ % 3)) -eq 0 ]; then
      # The last program here covers the screen while it is locked or nobody is signed in.
      echo "machine: $(case $(uname -s) in *-10.0-[3-9]????*|*-10.0-2[2-9]???*) echo Windows 11;; *) echo Windows;; esac) | $(sed -n 's/^model name[^:]*: *//p' /proc/cpuinfo | head -1) | $(grep -c ^processor /proc/cpuinfo) | $(awk '/^MemTotal/{t=$2} /^MemFree/{f=$2} END{print t " | " f}' /proc/meminfo)"
      if tasklist 2>/dev/null | grep -qi '^logonui'; then who=nobody; else who=person; fi
    fi
    [ -e /c/llm/owner/pause ] && state=paused || state=free
    echo "${card%$'\r'}, $who, $state" || exit
  done
