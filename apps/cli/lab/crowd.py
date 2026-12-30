"""Clients that behave badly, for demo.sh.

usage: crowd.py SOCKET SECONDS     one client that never reads stays connected; meanwhile
                                   100 clients at a time ask, wave after wave
       crowd.py SOCKET say TEXT    says TEXT to the agent, then prints what it answers
"""

import json
import socket
import sys
import threading
import time


def connect(place):
    client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    client.settimeout(10)
    client.connect(place)
    return client


def read(client):
    text = b""
    try:
        while part := client.recv(65536):
            text += part
    except ConnectionResetError:
        pass  # The agent closed without having read what we said.
    return text


def ask(place, start, answers):
    client = connect(place)
    start.wait()
    answers.append(json.loads(read(client))["version"])


def main():
    place, what = sys.argv[1], sys.argv[2]
    if what == "say":
        client = connect(place)
        client.sendall(sys.argv[3].encode())
        sys.stdout.buffer.write(read(client))
        return
    silent = connect(place)
    end = time.monotonic() + float(what)
    answers, waves = [], 0
    while time.monotonic() < end:
        start = threading.Barrier(100)
        clients = [threading.Thread(target=ask, args=(place, start, answers)) for _ in range(100)]
        for client in clients:
            client.start()
        for client in clients:
            client.join()
        waves += 1
    silent.close()
    print(f"waves={waves} asked={waves * 100} complete={answers.count(1)}")


main()
