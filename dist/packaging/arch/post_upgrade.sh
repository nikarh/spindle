# The body of the function nfpm wraps it in.
systemd-sysusers spindle.conf
systemd-tmpfiles --create spindle.conf
systemctl daemon-reload
# A running agent restarts with the new version; a scrub it was running is resumed.
systemctl try-restart spindle
