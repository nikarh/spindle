# Security

Spindle's server has no login of its own and full control of the schedule, self-tests and scrubs: it is meant to sit
behind a reverse proxy that authenticates, and to accept requests only from that proxy. Ways around that are security
issues: requests it accepts from anyone else, making it act for a page of another site, or making it do more than
it is configured to. So is anything that lets a caller of the agent's socket do more than its fixed set of calls
(read SMART data, start and stop self-tests and btrfs scrubs), or that gets the agent or the server out of their
sandboxes (the agent's systemd unit, the server's read-only container without capabilities).

Please report them privately, through
[GitHub's vulnerability reporting](https://github.com/nikarh/spindle/security/advisories/new), not in a public issue.
