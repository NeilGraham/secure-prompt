# Win32-OpenSSH 10.4 gives SSH sessions only the machine PATH. This adds the user's
# own PATH (from the registry). sshd sets BASH_ENV to this file for commands;
# ~/.bashrc sources it for interactive sessions.
if [ -z "$_SSH_USER_PATH" ]; then
  export _SSH_USER_PATH=1
  _p=$(reg.exe query 'HKCU\Environment' //v Path 2>/dev/null | tr -d '\r' | sed -n 's/^ *Path *REG_[A-Z_]* *//p')
  while [[ $_p =~ %([A-Za-z_][A-Za-z0-9_]*)% ]]; do _v=${BASH_REMATCH[1]}; _p=${_p//%$_v%/${!_v}}; done
  [ -n "$_p" ] && PATH="$PATH:$(cygpath -u -p "$_p")"
  unset _p _v
fi
