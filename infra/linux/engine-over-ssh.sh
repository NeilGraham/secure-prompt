#!/bin/sh
# The "engine" of a gateway whose model PC is another computer: an SSH session that runs the
# engine there and brings its port here. It ends when the gateway stops it.
#   engine-over-ssh.sh SSH-CONFIG HOST LOCAL-PORT
set -eu
# The far side stops the engine when its input ends, so keep that open.
tail -f /dev/null | ssh -F "$1" -T -o ExitOnForwardFailure=yes -L "127.0.0.1:$3:127.0.0.1:8080" "$2" |
  sed -u 's/^READY .*/ready/' # its first line has the engine's key
