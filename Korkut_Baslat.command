#!/bin/zsh
export LANG="${LANG:-en_US.UTF-8}"
export PATH="/Users/zencefilefendi/.local/bin:/Users/zencefilefendi/.korkut/builds/current:/opt/homebrew/bin:$PATH"
if [ ! -S "$HOME/.korkut/run/korkut.sock" ]; then
  nohup /Users/zencefilefendi/.local/bin/korkut serve >/dev/null 2>&1 &
fi
cd /Users/zencefilefendi/Korkut_Terminal || cd "$HOME"
exec /Users/zencefilefendi/.local/bin/korkut
