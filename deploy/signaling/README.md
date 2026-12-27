# 서버 PC에 시그널링 서버 켜 두기

서버 PC(Ubuntu 같은 systemd Linux, x86_64)에 시그널링 서버를 한 번 설치해 두면 재부팅하거나 서버가 죽어도 저절로 다시 켜집니다.
서버 PC에서는 아무것도 빌드하지 않습니다. GitHub Actions가 만들어 둔 1.8MB 실행 파일만 받습니다.

지금은 **같은 집 안(같은 공유기)** 에서 `ws://`로 쓰는 것까지입니다. 공유기 설정은 바꾸지 않습니다.
집 밖에서 접속하기와 `wss://`는 [#29](https://github.com/mojunsul/jojal/issues/29)에서 합니다.

## 설치

서버 PC에서 두 줄을 실행합니다.

```sh
curl -fLO https://github.com/mojunsul/jojal/releases/download/signaling-latest/jojal-server
sudo bash jojal-server install
```

끝나면 `앱에 넣을 서버 주소: ws://192.168.0.10:8787`처럼 나옵니다. 같은 집의 앱은 이 서버를 저절로 찾습니다. 못 찾으면 앱의 **설정**에 이 주소를 넣으세요.

- 8787 포트를 다른 서비스가 쓰고 있으면 알려 주고 멈춥니다. 그때는 `sudo bash jojal-server install --port 8790`처럼 다른 포트를 줍니다.
  앱은 8787에서만 서버를 저절로 찾으므로, 다른 포트를 쓰면 앱에 주소를 직접 넣어야 합니다.
- 방화벽(ufw)이 켜져 있으면 집 안에서만 열리게 하는 명령을 한 줄 보여 줍니다. 접속용 TCP와, 앱이 서버를 저절로 찾을 때 쓰는
  UDP(같은 번호)를 함께 엽니다. 방화벽은 스크립트가 직접 바꾸지 않습니다.

## 잘 켜졌는지 보기

```sh
jojal-server status
```

`✅ 켜져 있고 접속을 받아요`가 나오면 됩니다. 다른 컴퓨터에서도 닿는지는 이렇게 봅니다(주소는 위에 나온 것으로).

```sh
nc -vz 192.168.0.10 8787                              # Mac
Test-NetConnection 192.168.0.10 -Port 8787            # Windows PowerShell
```

## 업데이트

```sh
sudo jojal-server update
```

새 판을 받아 체크섬을 확인하고 바꿔 켭니다. 새 판이 15초 안에 접속을 받지 못하면 앞 판으로 되돌립니다.
**통화 중이 아닐 때 하세요.** 바꾸는 몇 초 동안 서버가 꺼집니다. 이미 이어진 앱의 통화는 계속되지만, 그 통화로 새로 부르거나 다시 연결할 수는 없습니다.

## 그 밖의 명령

| 하고 싶은 일 | 명령 |
| --- | --- |
| 바로 앞 판으로 되돌리기 | `sudo jojal-server rollback` |
| 로그 보기 | `sudo journalctl -u jojal-signaling -n 50` |
| 잠깐 끄기 / 켜기 | `sudo systemctl stop jojal-signaling` / `sudo systemctl start jojal-signaling` |
| 포트 바꾸기 | `/etc/jojal/signaling.env`를 고친 뒤 `sudo systemctl restart jojal-signaling` |
| 지우기 (데이터는 남김) | `sudo jojal-server uninstall` |
| 데이터와 설정까지 지우기 | `sudo jojal-server uninstall --purge` |

서버 PC의 주소는 공유기가 가끔 바꿀 수 있습니다. 갑자기 접속이 안 되면 `jojal-server status`로 주소를 다시 확인하세요.

## 무엇이 어디에 놓이나

| 곳 | 내용 |
| --- | --- |
| `/opt/jojal/versions/` | 받은 판 (지금 판, 앞 판을 포함해 최근 것만 남김) |
| `/etc/jojal/signaling.env` | 설정. 업데이트해도 그대로 |
| `/var/lib/jojal/` | 서버가 저장하는 데이터. 업데이트해도 그대로 |
| `/var/backups/jojal/` | 업데이트 직전의 데이터 백업, 최근 3개 |
| `/etc/systemd/system/jojal-signaling.service` | 서비스 파일. 업데이트하면 새 판으로 바뀜 |
| `/usr/local/bin/jojal-server` | 이 관리 명령 |

## 안전하게 돌리기

- 서버는 로그인할 수 없는 전용 사용자 `jojal`로 돌고, 자기 데이터 폴더 말고는 쓰지 못합니다.
- 인터넷에서 받는 일은 권한 없는 `nobody` 사용자로 합니다. 관리자 권한은 파일을 놓고 서비스를 켤 때만 씁니다.
- 다른 서비스를 방해하지 않게 메모리 256MB, CPU 코어 반 개를 상한으로 둡니다.
- 체크섬은 내려받다가 깨진 파일을 걸러 냅니다. 체크섬도 같은 릴리스에서 오므로, 이 GitHub 저장소 자체를 믿는 것이 전제입니다.

## 파일은 어떻게 만들어지나

`.github/workflows/signaling-release.yml`이 합니다.

- **PR:** 서버를 빌드하고, CI 컴퓨터의 진짜 systemd에서 설치, 강제 종료, 업데이트, 되돌리기, 지우기를 시험합니다. 공개하지 않습니다.
- **main에 머지된 뒤:** 같은 시험을 통과하면 GitHub 릴리스 `signaling-latest`에 올립니다. 저장소가 공개라 누구나 받을 수 있습니다.
  올라가는 것은 서버 실행 파일 묶음, `jojal-server` 스크립트, 판과 체크섬을 적은 `latest.txt`입니다.
