#!/usr/bin/env python3
"""One file over one TCP connection. An ordinary program that knows nothing of MeshNet.

  transfer.py serve ADDRESS PORT FILE [BYTES_PER_SECOND]
  transfer.py get ADDRESS PORT [PROGRESS_FILE]

`get` prints what arrived and the longest time in which nothing did. If PROGRESS_FILE is
given, it always holds the number of bytes received so far.
"""

import hashlib
import os
import socket
import sys
import threading
import time

CHUNK = 16 * 1024


def send(connection, data, rate):
    start = time.monotonic()
    try:
        with connection:
            for position in range(0, len(data), CHUNK):
                connection.sendall(data[position : position + CHUNK])
                if rate:
                    ahead = position / rate - (time.monotonic() - start)
                    time.sleep(max(0, ahead))
    except OSError:
        pass  # The other side went away. It says so itself.


def serve(address, port, path, rate=0):
    with open(path, "rb") as file:
        data = file.read()
    with socket.create_server((address, int(port))) as listener:
        while True:
            connection, _ = listener.accept()
            threading.Thread(target=send, args=(connection, data, int(rate)), daemon=True).start()


def get(address, port, progress=None):
    digest, received, longest = hashlib.sha256(), 0, 0.0
    with socket.create_connection((address, int(port)), timeout=3) as connection:
        connection.settimeout(300)
        start = last = time.monotonic()
        while data := connection.recv(CHUNK):
            now = time.monotonic()
            longest, last = max(longest, now - last), now
            digest.update(data)
            received += len(data)
            if progress:
                # In one step, so that nobody finds it empty.
                with open(progress + ".new", "w") as file:
                    file.write(str(received))
                os.replace(progress + ".new", progress)
    print(f"bytes={received} seconds={last - start:.2f} longest_pause={longest:.2f} sha256={digest.hexdigest()}")


try:
    {"serve": serve, "get": get}[sys.argv[1]](*sys.argv[2:])
except OSError as error:
    sys.exit(f"{type(error).__name__}: {error}")
except KeyboardInterrupt:
    pass
