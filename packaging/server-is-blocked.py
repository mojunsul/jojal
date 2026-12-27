"""CI: 앱이 접속할 서버 이름이 이 컴퓨터를 가리키는지 본다. 아니면 앱을 열지 않게 실패한다.

    python packaging/server-is-blocked.py <서버 이름>
"""
import ipaddress
import socket
import sys

found = {a[4][0] for a in socket.getaddrinfo(sys.argv[1], 443, type=socket.SOCK_STREAM)}
print(sys.argv[1], "→", ", ".join(sorted(found)))
outside = [a for a in found if not ipaddress.ip_address(a).is_loopback]
if outside:
    sys.exit("시험이 실제 서버에 접속하게 된다. hosts 파일에서 이 이름을 127.0.0.1로 돌려야 한다.")
