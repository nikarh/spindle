# The body of the function nfpm wraps it in.
systemd-sysusers spindle.conf
systemd-tmpfiles --create spindle.conf
systemctl daemon-reload
echo "spindle: review /etc/spindle/config.toml, then: systemctl enable --now spindle"
