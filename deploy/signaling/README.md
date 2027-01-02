# 서버 PC에 시그널링 서버 켜 두기

서버 PC(Ubuntu 같은 systemd Linux, x86_64)에 시그널링 서버를 한 번 설치해 두면 재부팅하거나 서버가 죽어도 저절로 다시 켜집니다.
서버 PC에서는 아무것도 빌드하지 않습니다. GitHub Actions가 만들어 둔 1.8MB 실행 파일만 받습니다.

앱은 정해진 공개 주소로만 접속합니다. 그래서 설치한 뒤 [인터넷에서 접속하기](#인터넷에서-접속하기-공개-서브도메인)까지 해야 앱에서 쓸 수 있습니다.

## 설치

서버 PC에서 두 줄을 실행합니다.

```sh
curl -fLO https://github.com/mojunsul/jojal/releases/download/signaling-latest/jojal-server
sudo bash jojal-server install
```

끝나면 `집 안 주소: ws://192.168.0.10:8787`처럼 나옵니다. 이 주소는 같은 공유기에서 터미널 `jojal`로 시험할 때만 씁니다.

- 8787 포트를 다른 서비스가 쓰고 있으면 알려 주고 멈춥니다. 그때는 `sudo bash jojal-server install --port 8790`처럼 다른 포트를 줍니다.
- 공유기나 방화벽에서 열 포트는 없습니다. Cloudflare Tunnel이 서버 PC 안에서 이 포트로 이어 줍니다.

## 잘 켜졌는지 보기

```sh
jojal-server status
```

`✅ 켜져 있고 접속을 받아요`가 나오면 됩니다. 다른 컴퓨터에서도 닿는지는 이렇게 봅니다(주소는 위에 나온 것으로).

```sh
nc -vz 192.168.0.10 8787                              # Mac
Test-NetConnection 192.168.0.10 -Port 8787            # Windows PowerShell
```

## 인터넷에서 접속하기 (공개 서브도메인)

내 도메인의 서브도메인(예: `jojal.example.com`)으로 집 밖에서도 접속하게 합니다. 도메인의 DNS가 Cloudflare에 있어야 합니다.
[Cloudflare Tunnel](https://developers.cloudflare.com/tunnel/)을 쓰므로 공유기 포트를 열지 않고, 집 IP가 DNS에 나오지 않으며, 인증서도 Cloudflare가 맡습니다.
터미널 `jojal`은 집 안과 Tailscale에서 쓰던 `ws://` 주소를 그대로 씁니다.

**먼저:** 서버 PC와 쓰는 사람 모두의 앱을 새 판으로 바꿉니다. 옛 앱은 이 주소로 저절로 접속하지 않습니다.

```sh
sudo jojal-server update
```

1. **서버 설정.** 서버 PC에서 실행합니다. 서브도메인은 한 단계만 씁니다(`jojal.example.com`은 되고 `a.jojal.example.com`은 Cloudflare의 무료 인증서에 들어가지 않습니다).

   ```sh
   sudo jojal-server public jojal.example.com
   ```

2. **터널 만들기.** 서버 PC에 이미 쓰는 터널이 있으면 3번으로 갑니다.
   Cloudflare 대시보드의 **Networking** > **Tunnels** > **Create Tunnel**에서 이름을 정하고, 운영체제로 Linux를 고른 뒤 화면에 나오는 명령을 서버 PC에서 실행합니다.
   명령에 든 토큰은 비밀번호와 같으니 다른 곳에 붙이지 마세요. 터널이 **Healthy**가 되면 됩니다.
3. **주소 잇기.** 그 터널의 **Routes** > **Add route** > **Published application**에서 Hostname에 `jojal.example.com`, Service URL에 `http://localhost:8787`을 넣습니다. DNS 기록은 저절로 생깁니다.
4. **확인.** 서버 PC에서 실행해 `✅ 인터넷에서 접속돼요`가 나오면 됩니다. 안 되면 어디를 볼지 함께 나옵니다.

   ```sh
   jojal-server status
   ```

5. **앱.** 앱은 `jojal.mojunsul.com`으로만 접속합니다. 다른 도메인을 쓰려면 `crates/core/src/lobby.rs`의 `SERVER`를 그 주소로 바꿔 빌드한 앱을 모두가 씁니다.

**알아 둘 것**

- 이 주소에 Cloudflare **Access**(로그인 화면)를 걸면 앱이 접속하지 못합니다. **Bot Fight Mode**도 앱을 막을 수 있습니다. `status`에 403이 나오면 이 둘을 보세요.
- Cloudflare는 누가 언제 접속하고 누구에게 전화했는지를 볼 수 있습니다. 통화 소리, 화면, 채팅은 볼 수 없습니다. 이 길로 가지 않고 기기끼리 직접 오갑니다.
- 다른 네트워크끼리 직접 이으려고 앱이 Cloudflare의 무료 STUN 서버(`stun.cloudflare.com`)에 자기 바깥 주소를 물어봅니다. 다른 서버를 쓰려면 `/etc/jojal/signaling.env`의 `JOJAL_ICE_STUN`을 바꾸고 서버를 다시 켭니다.
- 어떤 네트워크(일부 휴대폰 통신망이나 회사망)에서는 접속은 되는데 통화가 이어지지 않을 수 있습니다. 그때는 TURN 서버가 필요합니다([#30](https://github.com/mojunsul/jojal/issues/30)).

**다시 닫기:** `sudo jojal-server public off`를 실행하고, Cloudflare 터널의 Routes에서 이 주소를 지웁니다. 둘 다 해야 인터넷에서 닿지 않습니다.

### 집 밖에서 시험하기

컴퓨터 한 대는 집 네트워크에 두고, 다른 한 대는 휴대폰 핫스팟에 연결합니다. **두 대 모두 Tailscale을 끕니다.** 켜 두면 Tailscale로 이어져서 시험이 되지 않습니다.

1. 두 앱을 켜고, 서로 초록 점으로 보이는지 봅니다. (접속 확인)
2. 전화를 걸어 소리가 들리는지, 연결까지 몇 초 걸리는지 봅니다. (직접 연결 확인)
3. 화면을 공유해 봅니다.

1번은 되는데 2번이 안 되면 그 네트워크에는 TURN이 필요하다는 뜻입니다.

## 업데이트

### 스스로 업데이트하게 하기

서버 PC에서 한 번만 실행합니다. 그다음부터는 main에 서버 변경이 머지될 때마다 서버 PC가 스스로 새 판으로 바꿉니다.

```sh
sudo jojal-server update && sudo jojal-server auto on
```

1. main에 머지되면 GitHub Actions가 시험하고 서명해서 릴리스에 올립니다. 서버에 들어가는 것이 바뀌지 않았으면(앱 버전 번호, 앱 코드, 설명서, 시험) 올리지 않습니다.
2. Actions가 공개 주소로 "새 판이 나왔다"는 신호를 보냅니다.
3. 서버 PC가 릴리스를 확인합니다. 통화가 없는 채로 2분이 지나 있으면 바로 바꾸고, 통화 중이면 끝날 때까지 기다립니다.
4. 새 판이 15초 안에 켜지지 않으면 앞 판으로 되돌립니다. 그 판은 건너뛰고 다음 판을 기다립니다.

- **주기적으로 확인하지 않습니다.** 신호를 받았을 때와 부팅할 때 한 번만 확인합니다.
- **어떻게 됐는지 보기:** `jojal-server status`. 로그는 `sudo journalctl -u jojal-server-update`.
- **끄기:** `sudo jojal-server auto off`
- **신호가 닿지 않으면** Actions의 "서버 PC에 알리기"가 까닭을 적고 실패합니다. 고친 뒤 그 단계만 다시 돌리거나 서버 PC에서 `sudo jojal-server update`를 실행합니다.
- **손으로 되돌리면**(`rollback`) 되돌린 그 판은 다시 설치하지 않고, 그다음 판부터 바꿉니다.
- 일부러 꺼 둔 서버(`systemctl stop`)는 켜지 않습니다.

### 손으로 업데이트하기

```sh
sudo jojal-server update
```

새 판을 받아 서명과 체크섬을 확인하고 바꿔 켭니다. 켜지지 않으면 앞 판으로 되돌립니다. 통화가 있는지는 보지 않으니
**통화 중이 아닐 때 하세요.** 바꾸는 몇 초 동안 서버가 꺼집니다. 이미 이어진 앱의 통화는 계속되지만, 그 통화로 새로 부르거나 다시 연결할 수는 없습니다.

## 그 밖의 명령

| 하고 싶은 일 | 명령 |
| --- | --- |
| 바로 앞 판으로 되돌리기 | `sudo jojal-server rollback` |
| 로그 보기 | `sudo journalctl -u jojal-signaling -n 50` |
| 잠깐 끄기 / 켜기 | `sudo systemctl stop jojal-signaling` / `sudo systemctl start jojal-signaling` |
| 포트 바꾸기 | `/etc/jojal/signaling.env`를 고친 뒤 `sudo systemctl restart jojal-signaling` |
| 인터넷에 열도록 설정 / 끄기 | `sudo jojal-server public jojal.example.com` / `sudo jojal-server public off` |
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
| `/etc/systemd/system/jojal-server-update.*` | 자동 업데이트. `auto on`이 만들고 `auto off`가 지움 |
| `/run/jojal-signaling/` | 지금 통화가 있는지와 새 판 신호. 관리자만 볼 수 있고 서버가 꺼지면 없어짐 |
| `/usr/local/bin/jojal-server` | 이 관리 명령 |

## 안전하게 돌리기

- 서버는 로그인할 수 없는 전용 사용자 `jojal`로 돌고, 자기 데이터 폴더 말고는 쓰지 못합니다.
- 인터넷에서 받는 일은 권한 없는 `nobody` 사용자로 합니다. 관리자 권한은 파일을 놓고 서비스를 켤 때만 씁니다.
- 인터넷에 열었을 때는 주소 하나가 여는 접속 수와 속도에 상한을 두고, 가만히 있거나 받지 않는 접속은 끊습니다.
- 다른 서비스를 방해하지 않게 메모리 256MB, CPU 코어 반 개를 상한으로 둡니다.
- 설치하는 판에는 서명이 있어야 합니다. 열쇠는 앱 업데이트에 쓰는 것과 같고 GitHub secret `MAC_SIGNING_KEY`에만 있습니다. 릴리스의 파일이 바뀌거나 옛 판으로 낮춰져 있으면 설치하지 않습니다.
- 그 열쇠를 새로 만들면(`packaging/mac/new-signing-key.sh`) `jojal-server`의 공개키도 바꿔야 하고, 서버 PC는 새 `jojal-server`를 받아 `install`을 한 번 다시 해야 합니다.
- 처음 설치할 때 받는 `jojal-server`는 이 저장소의 릴리스를 그대로 믿는 것입니다. 서명은 그다음부터 지켜 줍니다.
- 새 판 신호는 누구나 보낼 수 있습니다. 그래서 신호에 담긴 것은 읽지 않고, 정해진 릴리스를 1분에 한 번까지만 확인합니다. 시그널링 서버에는 설치할 권한이 없고 빈 파일 하나만 만듭니다.

## 파일은 어떻게 만들어지나

`.github/workflows/signaling-release.yml`이 합니다.

- **PR:** 서버를 빌드하고, CI 컴퓨터의 진짜 systemd에서 설치, 강제 종료, 업데이트, 되돌리기, 신호를 받고 스스로 바꾸기, 지우기를 시험합니다. 공개하지 않습니다.
- **main에 머지된 뒤:** 같은 시험을 통과하고 서버에 들어가는 것이 바뀌었으면 서명해서 GitHub 릴리스 `signaling-latest`에 올리고 서버 PC에 알립니다. 저장소가 공개라 누구나 받을 수 있습니다.
  올라가는 것은 서버 실행 파일 묶음, `jojal-server` 스크립트, 판과 체크섬을 적고 서명한 `latest-signed.txt`, 서버에 들어간 것의 지문 `source.txt`입니다.
  `latest.txt`는 서명을 모르는 옛 `jojal-server`가 봅니다.
