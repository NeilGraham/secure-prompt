#!/bin/bash
# On a Windows model PC, inside the SSH session opened by 'spr run --ssh': starts Qwen and keeps
# it running while this session lives, and for as many minutes after as the argument says
# (see qwen-ondemand.ps1). First line of output is the result. The client holds our
# standard input open; when it closes (quit, crash, lost link) we stop.
up() { curl -s -m 2 http://127.0.0.1:8080/health | grep -q '"ok"'; }
beat=/c/llm/logs/heartbeat
[ -e /c/llm/owner/pause ] && { echo "AI sharing is paused on that PC"; exit 3; }
case ${1:-} in "" | *[!0-9]*) echo 0 ;; *) echo "$1" ;; esac >/c/llm/logs/keep
touch $beat
if ! up; then
  IFS=', ' read -r u m < <(nvidia-smi --query-gpu=utilization.gpu,memory.used --format=csv,noheader,nounits | head -1 | tr -d '\r')
  if [ "${m:-0}" -gt 3000 ] || [ "${u:-0}" -gt 60 ]; then echo "its graphics card is in use right now ($m MiB, $u%)"; exit 4; fi
  touch $beat
  schtasks //run //tn QwenOnDemand >/dev/null 2>&1 || { echo "could not start the model task"; exit 5; }
  SECONDS=0
  until up; do
    touch $beat
    if [ $SECONDS -gt 15 ] && ! tasklist 2>/dev/null | grep -qi '^llama-server'; then
      schtasks //end //tn QwenOnDemand >/dev/null 2>&1
      echo "the model program does not start there; Windows may be blocking it (Smart App Control)"; exit 6
    fi
    [ $SECONDS -lt 120 ] || { echo "the model did not load within 2 minutes"; exit 6; }
    sleep 1
  done
fi
read -r -a a < <(grep -v '^#' /c/llm/llama-args.txt | tr -d '\r' | tr '\n' ' ')
c=65536 n=1 shared=
for ((i = 0; i < ${#a[@]}; i++)); do
  case ${a[i]} in -c) c=${a[i+1]} ;; -np) n=${a[i+1]} ;; -kvu) shared=1 ;; esac
done
[ -n "$shared" ] || c=$((c / n))
echo "READY $(tr -d '\r\n' < /c/llm/api-key.txt) $c"
while [ ! -e /c/llm/owner/pause ]; do
  touch $beat
  read -r -t 5 _; [ $? -eq 1 ] && exit 0 # end of input: the client is gone
done
echo "PAUSED"
