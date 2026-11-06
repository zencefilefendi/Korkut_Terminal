#!/bin/zsh
export LANG="${LANG:-en_US.UTF-8}"
export PATH="/Users/zencefilefendi/.local/bin:/Users/zencefilefendi/.korkut/builds/current:/opt/homebrew/bin:/usr/local/bin:$PATH"
mkdir -p "$HOME/.korkut/run" && chmod 700 "$HOME/.korkut/run" 2>/dev/null
if [ ! -S "$HOME/.korkut/run/korkut.sock" ]; then
  nohup /Users/zencefilefendi/.local/bin/korkut serve >/dev/null 2>&1 &
fi
if command -v ollama >/dev/null 2>&1 && ! /usr/bin/nc -z 127.0.0.1 11434 >/dev/null 2>&1; then
  OLLAMA_HOST="127.0.0.1:11434" OLLAMA_FLASH_ATTENTION=1 OLLAMA_KV_CACHE_TYPE="q8_0" \
    nohup ollama serve >>"$HOME/.korkut/run/ollama.log" 2>&1 &
fi
cd /Users/zencefilefendi/Korkut_Terminal || cd "$HOME"
exec /Users/zencefilefendi/.local/bin/korkut
