# YT MP3 (Rust)

기존 Neutralinojs 버전(`y2mp3-neu`)을 Rust + egui로 재구현한 경량·고속 데스크톱 앱입니다.

## 왜 Rust인가?

- 런타임이 없어서 시작이 즉시 되고, 메모리 사용량이 매우 낮습니다.
- `rodio` + `egui` 조합으로 외부 WebView 없이 네이티브 GUI를 렌더링합니다.
- 백그라운드 작업(다운로드, AI 검색, OAuth 콜백)을 스레드로 분리해 UI가 절대 멈추지 않습니다.

## 기능 (기존 앱 전체 포팅)

### 🎵 플레이어
- 음악 폴더를 재귀 스캔해 **DEPTH 기반 디렉터리 트리**로 표시 (플레이리스트 개념 제거)
  - 폴더는 `▸ / ▾` 로 접고 펼치고, 파일은 깊이만큼 들여쓰기됩니다
  - 파일명·폴더명은 잘라서(`…`) 표시되고, 마우스를 올리면 전체 경로가 나옵니다
- mp3 / m4a / wav / ogg / opus / aac / flac 지원
- 재생 / 일시정지 / 이전 / 다음 / seek / 볼륨 / 정지
- 재생 순서(순서대로 / 셔플), 반복 동작 4종
- 검색(제목 · 파일명 · 폴더 경로), 제목순 / 최신순 정렬
- **재생 컨트롤은 하단 고정 패널**에 있어 창이 작아도 항상 보입니다

### 반응형 레이아웃
- 모든 탭이 창 크기에 맞춰 재배치됩니다 (720x520 でも 정상 동작)
- 긴 텍스트는 `…` 로 잘라서 표시하고, 버튼은 항상 보이는 위치에 배치
- egui의 `add_sized` 는 내부적으로 텍스트를 가운데 정렬하기 때문에
  `ui/common.rs` 의 `fixed_label()` 헬퍼(왼쪽 정렬 + 잘림)를 사용합니다

### ⬇️ 변환
- YouTube / Instagram / TikTok / Douyin / Xiaohongshu URL 배치 입력
- 유효 URL 개수 · 중복 · 잘못된 URL 실시간 분석
- MP3 변환 (96/128/192/256/320 kbps · mp3/m4a/wav/flac)
- 동영상 다운로드 (best/1080/720/480 · mp4/mkv/webm)
- 진행률 · ETA · 취소 · 작업 큐
- yt-dlp / ffmpeg 자동 탐색

### 🤖 AI 다운로더
- 키워드 입력 → YouTube 검색 → **AI가 직접 한 곡을 선택** → URL 자동 다운로드
- 제공자: **Gemini / Codex / Claude**
- 브라우저 로그인(OAuth 2.0 + PKCE) 방식이라 API Key 복붙이 필요 없습니다
- 계정별 **사용량 조회**, **모델 선택**, **기본 계정 지정**, **로그아웃**

### ⚙️ 설정
- AI 계정 테이블 (이름 / 종류 / 상태 / 모델 / 사용량)
- 음악·영상 저장 폴더 선택
- GitHub Release 기반 자동 업데이트 (확인 + 설치 후 재시작)

## 빌드

### 준비물
- Rust (stable)
- Windows: MSVC Build Tools 또는 MinGW-w64, Windows SDK

```bash
cargo build --release
```

산출물: `target/release/y2mp3-rust.exe`

### 실행

```bash
cargo run --release
```

릴리스 빌드(`cargo build --release`)에서는 **CMD 창이 뜨지 않습니다**
(`#![windows_subsystem = "windows"]`). 디버그 빌드에서는 로그를 볼 수 있도록
콘솔이 유지됩니다.

## 외부 의존성

| 도구 | 용도 | 미설치 시 |
| --- | --- | --- |
| `yt-dlp` | YouTube 등 다운로드 | 변환/AI 탭 버튼 비활성화 |
| `ffmpeg` | 오디오 추출 · 병합 | 변환/AI 탭 버튼 비활성화 |

둘 다 `PATH` 에 있거나 `resources/bin`, `bin` 폴더에 두면 자동으로 찾습니다.

## AI 로그인 방법

1. 설정 탭 → `Gemini 로그인` / `Codex 로그인` / `Claude 로그인`
2. 브라우저가 자동으로 열립니다. 평소 쓰는 계정으로 로그인
3. 완료되면 표에 `로그인됨` 으로 표시되고 사용량·모델 선택이 활성화됩니다
4. 토큰은 `%APPDATA%\y2mp3-rust\settings.json` 에 저장되며, 만료 전 자동 갱신됩니다

### Gemini 로그인 참고

- Google OAuth은 **confidential client** 라서 토큰 교환 시 `client_secret` 이 필요합니다.
  공식 Gemini CLI가 사용하는 OAuth client(client id + secret)를 그대로 사용합니다.
- 리다이렉트는 `http://127.0.0.1:<random>/oauth2callback` (loopback) 를 사용합니다.
- 기본적으로는 Generative Language API(`generativelanguage.googleapis.com`)로 호출하고,
  토큰이 거부되면 **Code Assist API**(`cloudcode-pa.googleapis.com`, Gemini CLI와 동일 경로)로
  자동으로 폴백합니다.
- 자체 OAuth client를 쓰려면 환경변수로 덮어쓸 수 있습니다:
  ```bash
  set GEMINI_OAUTH_CLIENT_ID=xxxx.apps.googleusercontent.com
  set GEMINI_OAUTH_CLIENT_SECRET=REMOVED_CLIENT_SECRET
  ```

### 모델 목록 (하드코딩 아님)

모델 목록은 **항상 제공자 API에서 직접 조회**합니다.

| 제공자 | 모델 목록 API |
| --- | --- |
| Codex | `GET https://chatgpt.com/backend-api/models` |
| Gemini | `GET https://generativelanguage.googleapis.com/v1beta/models` |
| Claude | `GET https://api.anthropic.com/v1/models` |

설정 탭의 계정 행에서:

- **모델 새로고침** — 해당 계정의 모델 목록을 다시 조회
- **사용 가능 확인** — 각 모델에 실제로 최소 요청을 보내서
  `사용 가능` / `사용 불가` 를 표시 (플랜/롤아웃에 따라 계정마다 다릅니다)

요청이 `model_not_found` 로 거절되면, 해당 계정에서 실제로 되는 모델을
API 목록 순서대로 자동 폴백합니다.

### 사용량 표시 기준

| 제공자 | 표시 내용 |
| --- | --- |
| Codex (ChatGPT) | 구독 **사용률 %** (5시간 창 / 주간 창) · 초기화까지 남은 시간 · 요청당 토큰 |
| Claude | 분당 토큰/요청 한도 **사용률 %** (1분마다 초기화) · 요청당 토큰 |
| Gemini | 요청당 입력·출력 토큰 (Google AI Studio 는 구독 사용률 API 미제공) |

Codex 는 플랜에 따라 `gpt-5-codex` 를 쓸 수 없는 경우가 있어서, 요청이 거부되면
`gpt-5` → `gpt-5-mini` → `codex-mini-latest` 순으로 자동 폴백하고,
성공한 모델을 계정 설정에 자동 저장합니다.

## AI 다운로더 사용법

1. AI 다운로더 탭 → 키워드 입력 (예: `아이유 밤편지`)
2. 사용할 계정과 모델 선택
3. `AI가 찾아서 자동으로 다운로드` 클릭
4. AI가 검색 결과에서 한 곡을 직접 골라 URL을 알려주고, 자동으로 MP3 변환·다운로드가 진행됩니다

## 글꼴 (한글 렌더링)

egui 기본 폰트는 라틴 문자만 지원해서 한글이 깨져 보입니다.
`src/fonts.rs` 가 실행 시점에 한글 capable 폰트를 자동으로 등록합니다.

우선순위:
1. `resources/fonts/` 에 번들된 폰트 (`KoreanFont.ttf`)
2. 시스템 폰트 — Windows `malgun.ttf`, macOS `AppleSDGothicNeo.ttc`, Linux `NotoSansCJK`
3. 이모지 `seguiemj.ttf`, 심볼 `seguisym.ttf` (화살표, 재생 버튼 등)

폰트를 직접 지정하고 싶으면 `resources/fonts/` 에 `.ttf` 를 넣으면 자동으로 우선 사용됩니다.

## 탭 바로가기

```bash
Y2MP3_TAB=settings cargo run --release   # player | convert | ai | settings
```

## 프로젝트 구조

```text
y2mp3-rust/
├── Cargo.toml
└── src/
    ├── main.rs              # 앱 부트스트랩, 탭 라우팅, 백그라운드 워커 폴링
    ├── fonts.rs             # 한글/이모지 폰트 자동 등록
    ├── settings.rs          # JSON 설정 저장 (계정, 폴더, prefs)
    ├── library.rs           # 음악 폴더 스캔 + 디렉터리 트리
    ├── player.rs            # rodio 재생 엔진
    ├── converter.rs         # yt-dlp / ffmpeg 다운로드·변환, URL 분석, 검색
    ├── updater.rs           # GitHub Release 자동 업데이트
    ├── providers/
    │   ├── mod.rs           # 제공자 공통 타입 (chat / pick_song / usage)
    │   ├── oauth.rs         # OAuth 2.0 + PKCE, loopback 콜백 서버
    │   ├── gemini.rs        # Google OAuth + Generative Language API
    │   ├── codex.rs         # ChatGPT/Codex OAuth + Responses API
    │   └── claude.rs        # Anthropic OAuth + Messages API
    └── ui/
        ├── common.rs        # 색상 상수
        ├── player_tab.rs
        ├── convert_tab.rs
        ├── ai_tab.rs
        └── settings_tab.rs
```

## 자동 업데이트

`updater.rs` 가 GitHub Releases 를 주기적으로 확인하고, 새 버전이 있으면 실행 파일을 교체합니다.
릴리스 자산 이름이 `y2mp3-rust.exe` 와 동일하면 자동 교체되고, `.exe` / `.zip` 도 지원합니다.
