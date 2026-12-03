# The body of the function nfpm wraps it in.
systemd-sysusers spindle-agent.conf
systemd-tmpfiles --create spindle-agent.conf
systemctl daemon-reload
echo "spindle-agent: systemctl enable --now spindle-agent; give Spindle's container the group spindle (getent group spindle)"
