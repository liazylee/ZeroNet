#!/usr/bin/env python3
"""A small conversation over one TCP connection. An ordinary program that knows nothing of MeshNet.

  talk.py serve NAME ADDRESS PORT
  talk.py ask ADDRESS PORT TEXT [TIMES] [SOURCE_PORT]
  talk.py hear ADDRESS PORT
  talk.py shout OWN_ADDRESS ADDRESS PORT TEXT

The server repeats each line, with its own name and the address it was called from.
`ask` prints the last answer. It fails if any answer was meant for somebody else.
`shout` sends one UDP packet and expects nothing. `hear` prints what arrives, and who says
that he sent it.
"""

import socket
import sys
import threading


def answer(connection, name, caller):
    with connection, connection.makefile("rw", newline="\n") as lines:
        try:
            for line in lines:
                lines.write(f"{line.strip()}, says the {name} to {caller}\n")
                lines.flush()
        except OSError:
            pass  # The other side went away.


def serve(name, address, port):
    with socket.create_server((address, int(port))) as listener:
        while True:
            connection, (caller, _) = listener.accept()
            threading.Thread(target=answer, args=(connection, name, caller), daemon=True).start()


def ask(address, port, text, times=1, source_port=0):
    source = ("", int(source_port))
    with socket.create_connection((address, int(port)), timeout=2, source_address=source) as connection:
        with connection.makefile("rw", newline="\n") as lines:
            for number in range(int(times)):
                expected = f"{text} {number + 1}"
                lines.write(expected + "\n")
                lines.flush()
                got = lines.readline().strip()
                if not got.startswith(expected + ","):
                    sys.exit(f"WRONG ANSWER: asked {expected!r}, got {got!r}")
    print(got)


def hear(address, port):
    with socket.socket(type=socket.SOCK_DGRAM) as listener:
        listener.bind((address, int(port)))
        while True:
            text, (sender, _) = listener.recvfrom(1000)
            print(f"{text.decode()}, from {sender}", flush=True)


def shout(own_address, address, port, text):
    with socket.socket(type=socket.SOCK_DGRAM) as sender:
        sender.bind((own_address, 0))
        sender.sendto(text.encode(), (address, int(port)))


try:
    {"serve": serve, "ask": ask, "hear": hear, "shout": shout}[sys.argv[1]](*sys.argv[2:])
except OSError as error:
    sys.exit(f"{type(error).__name__}: {error}")
except KeyboardInterrupt:
    pass
