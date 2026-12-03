# The body of the function nfpm wraps it in.
systemd-sysusers spindle-agent.conf
systemd-tmpfiles --create spindle-agent.conf
systemctl daemon-reload
# A running agent restarts with the new version; the server resumes a scrub it was running.
systemctl try-restart spindle-agent
