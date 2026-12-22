"""Choose distinct UDP + TCP ports for the simulator reconnect scenarios."""

import errno
import socket
import sys
from contextlib import ExitStack


def choose_ports(requested):
    ports = [None] * len(requested)
    with ExitStack() as held:
        # Reserve fixed ports first so an automatic choice can't take one.
        for index in sorted(range(len(requested)), key=lambda i: requested[i] == 0):
            wanted = requested[index]
            if not 0 <= wanted <= 65535:
                raise ValueError(f"invalid port {wanted}")
            for _ in range(16):
                udp = held.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
                tcp = held.enter_context(socket.socket(socket.AF_INET, socket.SOCK_STREAM))
                try:
                    udp.bind(("0.0.0.0", wanted))
                    port = udp.getsockname()[1]
                    tcp.bind(("0.0.0.0", port))
                except OSError as error:
                    if error.errno != errno.EADDRINUSE:
                        raise
                    if wanted:
                        raise ValueError(f"port {wanted} is in use") from error
                    # The kernel chose an unused UDP port that's busy on TCP.
                    # Keep the UDP socket open to get a different port next time.
                    continue
                ports[index] = port
                break
            else:
                raise ValueError("could not find a free UDP and TCP port")
    return ports


if __name__ == "__main__":
    try:
        print(*choose_ports([int(value) for value in sys.argv[1:]]), sep="\n")
    except (OSError, ValueError) as error:
        sys.exit(str(error))
