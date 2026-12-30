# What tools/e2e-game.sh asks a game, as a player's client would.
#
#   mc.py ping PORT            prints the server list's answer as JSON
#   mc.py login PORT NAME      prints "accepted", or "refused: " and the reason
#   mc.py png SIDE FILE        writes a square PNG
#
# It speaks the Minecraft handshake to 127.0.0.1. A login stops after the server's first answer,
# so nobody ever joins. A port with nothing listening exits with status 1.
import hashlib
import json
import socket
import struct
import sys
import uuid
import zlib


def varint(value):
    value &= 0xFFFFFFFF
    out = bytearray()
    while True:
        byte, value = value & 0x7F, value >> 7
        out.append(byte | (0x80 if value else 0))
        if not value:
            return bytes(out)


def string(text):
    data = text.encode()
    return varint(len(data)) + data


def send(sock, packet):
    sock.sendall(varint(len(packet)) + packet)


def take_varint(read):
    value = 0
    for at in range(5):
        byte = read(1)[0]
        value |= (byte & 0x7F) << (7 * at)
        if not byte & 0x80:
            return value
    raise ValueError("a number that does not end")


def receive(stream):
    def read(count):
        data = stream.read(count)
        if len(data) != count:
            raise EOFError("the connection ended")
        return data

    packet = read(take_varint(read))
    at = 0

    def inside(count):
        nonlocal at
        at += count
        return packet[at - count : at]

    return take_varint(inside), inside, packet


def connect(port, protocol, state):
    sock = socket.create_connection(("127.0.0.1", port), timeout=30)
    send(sock, b"\x00" + varint(protocol) + string("127.0.0.1") + struct.pack(">H", port) + varint(state))
    return sock, sock.makefile("rb")


def status(port):
    sock, stream = connect(port, -1, 1)
    with sock:
        send(sock, b"\x00")
        kind, inside, _ = receive(stream)
        assert kind == 0, kind
        return json.loads(inside(take_varint(inside)))


def offline_uuid(name):
    digest = bytearray(hashlib.md5(f"OfflinePlayer:{name}".encode()).digest())
    digest[6] = digest[6] & 0x0F | 0x30
    digest[8] = digest[8] & 0x3F | 0x80
    return uuid.UUID(bytes=bytes(digest))


def text_of(reason):
    """The words of a chat component, translation keys included."""
    if isinstance(reason, str):
        return reason
    if isinstance(reason, list):
        return "".join(map(text_of, reason))
    own = reason.get("text", "") + reason.get("translate", "")
    return own + "".join(" " + text_of(part) for part in reason.get("with", []) + reason.get("extra", []))


def login(port, name):
    protocol = status(port)["version"]["protocol"]
    sock, stream = connect(port, protocol, 2)
    with sock:
        send(sock, b"\x00" + string(name) + offline_uuid(name).bytes)
        kind, inside, _ = receive(stream)
        if kind == 0:
            return "refused: " + text_of(json.loads(inside(take_varint(inside))))
        # Login Success, or Set Compression before it.
        assert kind in (2, 3), kind
        return "accepted"


def png(side):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = b"".join(b"\x00" + b"".join(bytes((x * 4 % 256, y * 4 % 256, 128)) for x in range(side)) for y in range(side))
    header = struct.pack(">IIBBBBB", side, side, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


if __name__ == "__main__":
    command = sys.argv[1]
    if command == "png":
        with open(sys.argv[3], "wb") as out:
            out.write(png(int(sys.argv[2])))
        sys.exit()
    try:
        if command == "ping":
            print(json.dumps(status(int(sys.argv[2]))))
        else:
            print(login(int(sys.argv[2]), sys.argv[3]))
    except (OSError, EOFError) as error:
        print(f"mc.py: {error}", file=sys.stderr)
        sys.exit(1)
