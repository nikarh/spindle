//! Spindle's host agent interface, over a minimal [Varlink](https://varlink.org/) of our own: NUL-terminated JSON
//! messages on a unix socket. `wire` is the protocol, `agent` the interface (types, errors and a blocking client).
//! Only what the agent and the server need: a call gets exactly one reply (no `more`, no `upgrade`).

pub mod agent;
pub mod wire;
