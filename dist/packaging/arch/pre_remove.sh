# The body of the function nfpm wraps it in.
systemctl disable --now spindle-agent >/dev/null 2>&1 || true
