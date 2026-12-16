#!/bin/bash
# On a Windows model PC whose gateway runs on another computer: prints how the PC is, a line
# every 5 seconds, for as long as the SSH session lives. It changes nothing.
#   card, memory in MiB, used, load in %, person or nobody, paused or free
n=0 who=nobody
nvidia-smi --query-gpu=name,memory.total,memory.used,utilization.gpu --format=csv,noheader,nounits -l 5 |
  while read -r card; do
    if [ $((n++ % 3)) -eq 0 ]; then
      # This program covers the screen while it is locked or nobody is signed in.
      if tasklist 2>/dev/null | grep -qi '^logonui'; then who=nobody; else who=person; fi
    fi
    [ -e /c/llm/owner/pause ] && state=paused || state=free
    echo "${card%$'\r'}, $who, $state" || exit
  done
