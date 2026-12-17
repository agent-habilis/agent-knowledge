---
default: minor
---

# Send the client name and version to our relays

The relays moved to `agent-habilis.com`. A peer now tells a relay of
`*.agent-habilis.com` its name (`agent-knowledge`) and version, and nothing
else. Set `DO_NOT_TRACK=1` to send nothing. This also moves habilis-network
to a newer revision, which drops the gossip transport.
