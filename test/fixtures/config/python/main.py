import os
import socket
import sys

import wit
from wit.exports.wasi import cli_v0_2

# Load the codec while freezing the interpreter.
"".encode("idna")


@wit.guest
class WitWorld(wit.WorldExports):

    def t_stdout(self, msg: str) -> None:
        print(msg)

    def t_stdin(self) -> None:
        value = input()
        print(f"read: {value}")

    def t_stderr(self) -> None:
        print("error!", file=sys.stderr)

    def t_env(self) -> str:
        return os.getenv("TEST_VAR", "TEST_VAR IS NONE")

    def t_inherit_env(self) -> str:
        return os.getenv("HOME", "HOME IS NONE")

    def t_preopen(self) -> None:
        with open("./ro/f1.txt") as f:
            print("./ro/f1.txt RO:", f.read())

        try:
            with open("./ro/f1.txt", "w") as f:
                f.write("unexpected write")
        except PermissionError:
            print("./ro/f1.txt write denied")

        with open("./rw/f2.txt", "w") as f:
            f.write("./rw/f2.txt OK")

    def t_args(self) -> None:
        print(sys.argv)

    def foo(self, host: str, port: int) -> bool:
        try:
            with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
                s.connect((host, port))
                return True
        except OSError:
            return False


@cli_v0_2.run.guest
class Run(cli_v0_2.Run):
    def run(self) -> None:
        try:
            host = sys.argv[0]
            port = sys.argv[1]

            with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
                print(f"Start server {host}:{port}")
                s.settimeout(10)
                s.bind((host, int(port)))
                s.listen()
                conn, addr = s.accept()
                with conn:
                    print(f"Connected by {addr}")

        except Exception as e:
            print(e)
