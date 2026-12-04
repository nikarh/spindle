#!/usr/bin/env bash
# Installs the agent's .deb on this machine as a user would, checks the agent runs and answers on its socket, and
# purges it again. For CI runners (systemd, sudo) and a systemd container (as root).
#
#   scripts/check-deb.sh <package.deb>
set -euo pipefail

deb=$(realpath "$1")
sudo=()
[[ $(id -u) == 0 ]] || sudo=(sudo)
dpkg-deb --info "${deb}"
"${sudo[@]}" apt-get install -y "${deb}"
spindle-agent --version
getent passwd spindle-agent
getent group spindle
systemctl is-enabled spindle-agent
systemctl is-active spindle-agent
for _ in $(seq 20); do
  [[ -S /run/spindle/agent.sock ]] && break
  sleep 0.5
done
"${sudo[@]}" stat -c '%n %U:%G %a' /run/spindle /run/spindle/agent.sock
"${sudo[@]}" apt-get purge -y spindle-agent
if systemctl is-active --quiet spindle-agent || [[ -e /var/lib/spindle-agent || -e /usr/bin/spindle-agent ]]; then
  echo "spindle-agent is still running or left files behind after purge" >&2
  exit 1
fi
echo "the .deb installs, runs and purges cleanly"
