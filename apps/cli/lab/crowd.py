"""Clients that behave badly, and a steady ping, for demo.sh.

usage: crowd.py SOCKET             one client that never reads stays connected; meanwhile
                                   100 clients at a time ask, wave after wave, until SIGTERM
       crowd.py SOCKET say TEXT    says TEXT to the agent, then prints what it answers
       crowd.py ping ADDRESS COUNT one ping after the other
"""

import json
import os
import signal
import socket
import struct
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


def checksum(packet):
    total = sum(struct.unpack(f"!{len(packet) // 2}H", packet))
    while total >> 16:
        total = (total & 0xFFFF) + (total >> 16)
    return ~total & 0xFFFF


def ping(address, count):
    """The program ping measures with the time of day, which jumps in WSL."""
    line = socket.socket(socket.AF_INET, socket.SOCK_RAW, socket.IPPROTO_ICMP)
    line.settimeout(1)
    identity, times = os.getpid() & 0xFFFF, []
    for number in range(count):
        body = struct.pack("!HH", identity, number & 0xFFFF) + bytes(56)
        question = struct.pack("!BBH", 8, 0, checksum(b"\x08\0\0\0" + body)) + body
        start = time.monotonic()
        line.sendto(question, (address, 0))
        try:
            while line.recv(2048)[20:] != struct.pack("!BBH", 0, 0, checksum(bytes(4) + body)) + body:
                pass
            times.append((time.monotonic() - start) * 1000)
        except TimeoutError:
            pass
        time.sleep(0.005)
    lost = f"{count - len(times)} of {count} lost"
    if times:
        times.sort()
        lost += f", median {times[len(times) // 2]:.2f} ms, longest {times[-1]:.2f} ms"
    print(lost)


def main():
    place, *more = sys.argv[1:]
    if place == "ping":
        ping(more[0], int(more[1]))
        return
    if more:  # say TEXT
        client = connect(place)
        client.sendall(more[1].encode())
        sys.stdout.buffer.write(read(client))
        return
    stop = threading.Event()
    signal.signal(signal.SIGTERM, lambda *_: stop.set())
    silent = connect(place)
    answers, waves = [], 0
    while not stop.is_set():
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
