#!/usr/bin/env python3
"""Holds the port on which computers find each other, until it is ended: no Weave that starts meanwhile hears another
one. Says "held", or why not: then somebody uses a Weave here, and nothing may be tried beside it.
`no-search.py check` only looks."""
import signal
import socket
import sys

PORT = 1716
with socket.socket() as weave:
    if weave.connect_ex(("127.0.0.1", PORT)) == 0:
        sys.exit(f"error: a Weave or KDE Connect runs here already: something answers at port {PORT}")
hold = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
try:
    hold.bind(("", PORT))
except OSError as e:
    sys.exit(f"error: a Weave or KDE Connect runs here already: port {PORT}: {e}")
print("held", flush=True)
if sys.argv[1:] != ["check"]:
    signal.pause()
