#!/usr/bin/env python3
"""켜져 있는 TURN 서버를 앱처럼, 또 나쁜 마음을 먹은 사람처럼 써 본다.

    test-turn.py <주소> <비밀 값> [closed]

closed를 붙이면 아무도 쓰지 못하는지만 본다.

test-turn.sh가 부른다. 표준 라이브러리만 쓴다.
"""
import base64, hashlib, hmac, os, socket, struct, sys, time

HOST, SECRET = sys.argv[1], sys.argv[2]
PORT, RELAY, PORTS = 3478, "127.0.0.77", range(49152, 49408)
PER_ADDRESS = 48  # 한 인터넷 주소가 쓰는 자리
COOKIE = 0x2112A442
ALLOCATE, REFRESH, SEND, DATA, PERMIT = 3, 4, 6, 7, 8
USERNAME, INTEGRITY, ERROR, PEER, PAYLOAD, REALM, NONCE, RELAYED, TRANSPORT, LIFETIME = (
    0x6, 0x8, 0x9, 0x12, 0x13, 0x14, 0x15, 0x16, 0x19, 0xD)


def attribute(kind, value):
    return struct.pack("!HH", kind, len(value)) + value + bytes(-len(value) % 4)


def address(ip, port):
    raw = struct.unpack("!I", socket.inet_aton(ip))[0]
    return struct.pack("!BBHI", 0, 1, port ^ (COOKIE >> 16), raw ^ COOKIE)


def read_address(value):
    _, _, port, raw = struct.unpack("!BBHI", value[:8])
    return socket.inet_ntoa(struct.pack("!I", raw ^ COOKIE)), port ^ (COOKIE >> 16)


def parse(message):
    kind, size = struct.unpack("!HH", message[:4])
    found, at = {}, 20
    while at < 20 + size:
        k, n = struct.unpack("!HH", message[at:at + 4])
        found.setdefault(k, message[at + 4:at + 4 + n])
        at += 4 + n + (-n % 4)
    return kind, found


class Client:
    """TURN에 자리 하나를 얻는 사람."""

    def __init__(self, who="tester", expires=3600, password=None):
        self.user = f"{int(time.time()) + expires}:{who}".encode()
        right = base64.b64encode(hmac.new(SECRET.encode(), self.user, hashlib.sha1).digest())
        self.password = right if password is None else password.encode()
        self.open()

    def open(self):
        self.realm = self.nonce = None
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1 << 21)
        self.socket.settimeout(2)
        self.socket.connect((HOST, PORT))

    def ask(self, method, *attributes):
        """요청을 보내고 (오류 번호 또는 0, 속성들)을 돌려준다."""
        for _ in range(3):
            body = b"".join(attributes)
            if self.nonce:
                body += attribute(USERNAME, self.user) + attribute(REALM, self.realm) + attribute(NONCE, self.nonce)
            tid = os.urandom(12)
            if self.nonce:
                key = hashlib.md5(self.user + b":" + self.realm + b":" + self.password).digest()
                head = struct.pack("!HHI", method, len(body) + 24, COOKIE) + tid
                body += attribute(INTEGRITY, hmac.new(key, head + body, hashlib.sha1).digest())
            self.socket.send(struct.pack("!HHI", method, len(body), COOKIE) + tid + body)
            while (reply := self.socket.recv(2048))[8:20] != tid:
                pass
            kind, found = parse(reply)
            if kind & 0x110 != 0x110:
                return 0, found
            code = found[ERROR][2] * 100 + found[ERROR][3]
            first = self.nonce is None
            self.realm, self.nonce = found.get(REALM, self.realm), found.get(NONCE, self.nonce)
            if not (code == 438 or code == 401 and first):
                return code, found
        return code, found

    def allocate(self):
        code, found = self.ask(ALLOCATE, attribute(TRANSPORT, bytes([17, 0, 0, 0])))
        while code == 437:  # 방금 떠난 사람과 같은 포트를 받았다
            self.socket.close()
            self.open()
            code, found = self.ask(ALLOCATE, attribute(TRANSPORT, bytes([17, 0, 0, 0])))
        self.relay = None if code else read_address(found[RELAYED])
        return code

    def permit(self, ip):
        return self.ask(PERMIT, attribute(PEER, address(ip, 0)))[0]

    def send(self, to, data):
        body = attribute(PEER, address(*to)) + attribute(PAYLOAD, data)
        self.socket.send(struct.pack("!HHI", SEND | 0x10, len(body), COOKIE) + os.urandom(12) + body)

    def receive(self, wait=2.0):
        self.socket.settimeout(wait)
        try:
            while True:
                kind, found = parse(self.socket.recv(2048))
                if kind == DATA | 0x10:
                    return found[PAYLOAD]
        except TimeoutError:
            return None

    def leave(self):
        if self.relay:
            self.ask(REFRESH, attribute(LIFETIME, bytes(4)))
        self.socket.close()


def pair(who="tester"):
    a, b = Client(who), Client(who)
    for c in (a, b):
        assert c.allocate() == 0, "자리를 얻지 못함"
        assert c.permit(RELAY) == 0, "이 서버의 다른 자리로 보내지 못함"
    return a, b


def without_a_password():
    stranger = Client()
    stranger.socket.send(struct.pack("!HHI", ALLOCATE, 8, COOKIE) + os.urandom(12)
                         + attribute(TRANSPORT, bytes([17, 0, 0, 0])))
    kind, found = parse(stranger.socket.recv(2048))
    assert kind == 0x113 and found[ERROR][2:4] == b"\x04\x01", "비밀번호 없이 됨"


def only_with_a_password():
    without_a_password()
    assert Client(password="guess").allocate() == 401, "틀린 비밀번호로 됨"
    assert Client(expires=-60).allocate() == 401, "시간이 지난 비밀번호로 됨"


def nobody_gets_in():
    without_a_password()
    code = Client().allocate()
    assert code, "설정이 없는데 자리를 줌"


def two_apps_meet_here():
    a, b = pair()
    for c in (a, b):
        assert c.relay[0] == RELAY and c.relay[1] in PORTS, c.relay
    a.send(b.relay, b"hello")
    assert b.receive() == b"hello"
    b.send(a.relay, b"hi")
    assert a.receive() == b"hi"
    a.leave(), b.leave()


def nowhere_else():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.connect(("192.0.2.1", 9))
        lan = s.getsockname()[0]
    a, b = pair()
    for ip in ["8.8.8.8", "192.168.0.1", "10.0.0.1", "127.0.0.1", "169.254.169.254", lan]:
        assert a.permit(ip) == 403, f"{ip}로 보낼 수 있음"
    # 모든 주소에서 듣는 다른 프로그램이 서버 PC에 있어도 닿지 않는다.
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as other:
        other.bind(("0.0.0.0", 0))
        other.settimeout(1)
        a.send((RELAY, other.getsockname()[1]), b"x")
        try:
            other.recv(10)
            raise AssertionError("서버 PC의 다른 프로그램에 닿음")
        except TimeoutError:
            pass
    a.send(b.relay, b"still fine")
    assert b.receive() == b"still fine"
    a.leave(), b.leave()


def seats_per_address():
    # 앱은 접속할 때마다 새 비밀번호를 받지만 이름은 같다.
    many = [Client("one", expires=3600 + i) for i in range(PER_ADDRESS + 1)]
    codes = [c.allocate() for c in many]
    assert codes == [0] * PER_ADDRESS + [486], codes
    other = Client("two")
    assert other.allocate() == 0, "다른 사람까지 막힘"
    for c in [*many, other]:
        c.leave()


def speed(pairs, seconds, mbps_each):
    """쌍마다 이만큼 보내 보고, 모두 합쳐 받은 양을 Mbps로 돌려준다."""
    size = 1100
    gap = size * 8 / (mbps_each * 1e6 * len(pairs))
    start = time.monotonic()
    sent = got = 0
    for _, b in pairs:
        b.socket.setblocking(False)
    while (now := time.monotonic() - start) < seconds:
        while sent * gap < now:
            a, b = pairs[sent % len(pairs)]
            a.send(b.relay, bytes(size))
            sent += 1
        # 처음 2초는 몰아서 보내도 되는 몫이 있어 세지 않는다
        for _, b in pairs:
            try:
                while n := len(b.socket.recv(2048)):
                    got += n if now > 2 else 0
            except BlockingIOError:
                pass
    return got * 8 / (seconds - 2) / 1e6


def speed_limits():
    one = [pair("fast")]
    alone = speed(one, 5, 6)
    print(f"자리 하나: {alone:.1f}Mbps")
    assert 1.5 < alone < 3, "자리 하나의 상한은 2.5Mbps"
    pairs = one + [pair(f"fast{i // 8}") for i in range(15)]
    total = speed(pairs, 7, 2)
    print(f"16쌍이 2Mbps씩: 모두 {total:.1f}Mbps")
    assert 15 < total < 22, "모두 합친 상한은 20Mbps"
    for p in pairs:
        for c in p:
            c.socket.settimeout(2)
            c.leave()


checks = [only_with_a_password, two_apps_meet_here, nowhere_else, seats_per_address, speed_limits]
for check in [nobody_gets_in] if "closed" in sys.argv else checks:
    check()
    print("통과:", check.__name__)
