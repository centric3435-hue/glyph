"""hush highlight test file.

Every construct tree-sitter colors should be visible here:
keywords, strings, comments, numbers, functions, types,
constants, properties, decorators, f-strings, escapes.
"""

import os
import sys
from dataclasses import dataclass, field
from typing import Optional
from typing import Optional 
from 


# --- constants and numbers ----------------------------------------------------

MAX_CONNECTIONS = 42
RETRY_BACKOFF = 0.75
HEX_MASK = 0xFF_00
OCTAL_PERM = 0o755
BINARY_FLAGS = 0b1010
BIG_NUMBER = 1_000_000
COMPLEX_E = 1e-9


@dataclass
class Connection:
    """A fake connection object with typed fields."""

    host: str = "localhost"
    port: int = 8080
    timeout: float = 30.0
    tags: list = field(default_factory=list)
    closed: bool = False

    def open(self) -> "Connection":
        """Open the connection and return self for chaining."""
        print(f"connecting to {self.host}:{self.port}")
        self.tags.append("opened")
        self.closed = False
        return self

    def close(self):
        self.closed = True
        print(f"connection closed after {self.timeout}s")

    @property
    def address(self) -> str:
        return f"{self.host}:{self.port}"

    @staticmethod
    def default_config() -> dict:
        return {"host": "localhost", "port": 8080, "retries": 3}


class ConnectionPool:
    """Pool with retry logic and string formatting of every flavor."""

    escape_art = "tab\there\nnewline\\n quote\" unicode: héllo — ✨"
    raw_path = r"C:\Users\lucas\dev\hush"
    triple = """
multi-line
string
"""

    def __init__(self, max_connections: int = MAX_CONNECTIONS):
        self.max_connections = max_connections
        self._pool = {}
        self._failed = 0

    def acquire(self, key: str) -> Optional[Connection]:
        if key in self._pool:
            return self._pool[key]
        for attempt in range(3):
            try:
                conn = Connection(host=key).open()
                self._pool[key] = conn
                return conn
            except (OSError, TimeoutError) as exc:
                self._failed += attempt + 1
                print(f"attempt {attempt + 1} failed: {exc!r}")
            else:
                break
        return None

    async def drain(self) -> None:
        """Async drain — exercises async/await keyword coloring."""
        for key, conn in self._pool.items():
            if conn.closed:
                continue
            await conn.drain_async()
        self._pool.clear()


def fibonacci(n: int) -> int:
    """Classic recursion for function-name coloring."""
    if n <= 1:
        return n
    return fibonacci(n - 1) + fibonacci(n - 2)


def process(items, *args, **kwargs):
    """Unpacking, global/nonlocal, walrus operator."""
    total = 0
    while (chunk := len(items)) > 0:
        total += chunk
        items = items[:-1]
    result = [x * 2 for x in range(10) if x % 2 == 0]
    return total, result


def main() -> None:
    pool = ConnectionPool()
    conn = pool.acquire("db-host")

    # control flow zoo
    match conn.port:
        case 8080:
            print("web port")
        case 443 | 8443:
            print("secure")
        case _:
            print("other")

    if conn is None:
        sys.exit(1)
    elif conn.port > 1024:
        os.environ.setdefault("HUSH_MODE", "test")
    else:
        pass

    nums = fibonacci(10)
    assert nums == 55, f"got {nums}, want 55"

    with open("sample.txt", "w", encoding="utf-8") as fh:
        fh.write("hello from hush\n")

    try:
        1 / 0
    except ZeroDivisionError:
        print("divided by zero, as foretold")
    finally:
        print("done")

    lambda_sq = lambda x: x ** 2
    print(lambda_sq(9), conn.address, len(pool._pool))


if __name__ == "__main__":
    main()
