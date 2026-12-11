# muser

YouTube Music 스타일의 AI 음악 플레이어입니다. 예전 Neutralinojs 버전(`y2mp3-neu`)을 Rust + egui로 재구현했습니다.

## 왜 Rust인가?

- 런타임이 없어서 시작이 즉시 되고, 메모리 사용량이 매우 낮습니다.
- `rodio` + `egui` 조합으로 외부 WebView 없이 네이티브 GUI를 렌더링합니다.
- 백그라운드 작업(다운로드, AI 검색, OAuth 콜백)을 스레드로 분리해 UI가 절대 멈추지 않습니다.

## 기능 (기존 앱 전체 포팅)

### 🧭 화면 구성
- **접이식 사이드바**로 화면을 이동합니다 (`☰` 로 열고 `«` 로 접기)
- **AI 대화 (Home)**: AI DJ와 대화하는 기본 화면. 곡 찾기·다운로드·재생·정리까지 문장으로 요청
- **내 음악**: 폴더 목록, 곡 목록, 하단 재생 바
- **다운로드**: URL을 MP3/동영상으로 변환하고 작업 큐 확인 (MP3는 저장할 폴더를 고를 수 있음)
- **설정**: AI 계정, 재생 방식, 저장 폴더, 다운로드 도구, 업데이트
- 어두운 남색 바탕에 보라색 포인트 색을 쓰는 새 디자인
- 앱을 켜면 **Home**이 먼저 열립니다

### 🎵 플레이어
- 왼쪽에 **폴더 목록**, 가운데에 **고른 폴더의 곡 목록**을 보여줍니다 (플레이리스트 개념 없음, 폴더가 곧 목록)
  - 폴더를 누르면 그 폴더(하위 폴더 포함)의 곡만 나오고, 위쪽 경로(`내 음악 › 드라이브`)로 돌아갈 수 있어요
  - 빈 폴더도 목록에 보입니다

### 📁 폴더 관리
- **새 폴더 / 이름 바꾸기 / 지우기**: 폴더를 오른쪽 클릭하거나 `⋯ 폴더 관리` 메뉴에서
  - 폴더를 지워도 안의 곡은 지우지 않고 위 폴더로 옮깁니다. 음악이 아닌 파일이 있으면 지우지 않아요
- **곡 옮기기**: 곡을 체크해 `📁 폴더로 옮기기`, 또는 곡을 끌어서 왼쪽 폴더에 놓기
  - 같은 이름의 파일이 있으면 덮어쓰지 않고 `(2)` 를 붙입니다
- **가수별로 나누기**: 태그나 `가수 - 제목` 파일명으로 가수를 찾아 가수 폴더로 옮깁니다
- **이 폴더 재생**: 폴더 하나만 재생 목록으로 틀기 (폴더를 두 번 클릭해도 됩니다)
- 재생 중인 곡을 옮겨도 그 자리부터 이어서 재생됩니다
- mp3 / m4a / wav / ogg / opus / aac / flac 지원
- 재생 / 일시정지 / 이전 / 다음 / seek / 볼륨 / 정지
- 재생 순서(순서대로 / 셔플), 반복 동작 4종
- 검색(제목 · 파일명 · 폴더 경로), 제목순 / 최신순 정렬
- **재생 컨트롤은 하단 고정 패널**에 있어 창이 작아도 항상 보입니다
- **AI 자동 DJ**: 곡이 끝나면 AI가 다음 곡을 고르는 모드 (최근 5곡은 다시 고르지 않음)

### ▶ YouTube 바로 재생 (스트리밍)
- **Settings → 재생 방식 → YouTube 바로 재생**을 켜면 곡을 다운로드하지 않고 즉시 재생합니다
- `yt-dlp`가 오디오 스트림 주소를 찾고 `ffmpeg`가 바로 디코딩하므로 **파일이 저장되지 않습니다**
- YouTube 웹 플레이어를 거치지 않아 **광고 없이** 노래가 바로 시작됩니다
- 라이브러리에 이미 있는 곡은 다운로드 대신 로컬 파일로 재생합니다
- 채팅과 플레이어에 `YouTube 스트리밍 · 광고 없음` 표시가 나타납니다
- 끄면 기존처럼 MP3로 다운로드한 뒤 재생하고 라이브러리에 보관합니다

### 🤖 AI가 음악 플레이어를 컨트롤 (살아있는 DJ)
**프롬프트 한 줄로 플레이어 전체를 제어합니다.**

- 예: `프리텐더 받고 틀어줘` → YouTube 검색 → 다운로드 → **자동 재생**
- 예: `기분 꿀꿀한데 신나는 노래 틀어줘 그리고 자동 추천으로 계속 틀어줘` → 라이브러리에서 골라 재생 + 자동 DJ 켜기
- 예: `볼륨 0.7로, 30초 지점으로, 일시정지/다음 곡/큐 추가` → 플레이어 제어
- AI가 사용하는 도구: `search_library`, `search_youtube`, `download`, `play`, `pause/resume/stop`, `next/previous`, `seek`, `volume`, `queue_add/clear`, `auto_dj`, `tidy`, `queue_build`, `now_playing`, `library_summary`
- 계획을 JSON으로 만들어 순서대로 실행하고, 결과를 대화창에 보고합니다

#### 자연어 이해와 실행 보장

**문장의 의미는 AI 모델이 이해합니다.** 모델은 사용자의 말을 읽고
`search_library`, `download`, `play`, `queue_add`, `auto_dj` 같은 도구를 골라
JSON 계획으로 답합니다. 아래 규칙은 모델이 "찾아볼게요"라고만 답하거나
검색 단계에서 멈췄을 때만 개입하는 **안전망**입니다.

| 사용자 말 | 모델이 놓쳐도 앱이 보장하는 동작 |
| --- | --- |
| `캐치캐치 받아줘` | YouTube 검색 → **다운로드** (라이브러리 검색만 하고 끝내지 않음) |
| `프리텐더 받고 틀어줘` | YouTube 검색 → 다운로드 → **완료 즉시 자동 재생** |
| `프리텐더 받으라고` | 위와 동일하게 다운로드까지 수행 |
| `캐치캐치` (곡 제목만) | YouTube 검색 → 다운로드 |
| `기분 꿀꿀한데 신나는 노래 틀어줘` | 라이브러리에서 곡 선택 → 재생 (검색 결과가 없으면 라이브러리에서 샘플링) |
| `... 자동 추천으로 계속 틀어줘` | 위 동작 + **자동 DJ 켜기** |
| `... 5개 큐에 넣어줘` | **큐 구성/추가** (한 곡만 재생하고 끝내지 않음) |
| `2곡만 찾아서 받아줘` | 검색 결과의 **서로 다른 곡**을 2개 다운로드 |
| `지금 곡 틀어줘` | 재생 중인 곡을 그대로 재생 (새로 검색·다운로드하지 않음) |
| `정리하지 마 / 받지 마` | 부정문을 인식해 해당 작업을 실행하지 않음 |
| `방금 그 노래 뭐야?` | 재생 정보만 답변 (질문에 곡을 틀지 않음) |

- `download` 단계의 `autoplay: true` 가 "받고 틀어줘"의 표준 흐름입니다.
  다운로드가 끝나면 앱이 파일을 재생하고 대화창에 `▶ 자동 재생: 제목` 을 남깁니다.
- 검색 단계에는 `r1`, `r2` 같은 id가 자동으로 붙고, 모델이 `from` 을 빠뜨려도
  가장 최근 검색 결과와 연결됩니다.
- 다운로드가 실패/취소되면 예약된 자동 재생·큐 추가도 함께 정리됩니다.
- 자동 DJ가 다음 곡을 고르지 못하면(오프라인·한도 초과) 라이브러리의 다른 곡으로
  계속 재생합니다. **최근 5곡은 후보에서 제외**하며, AI가 실수로 최근 곡을 골라도
  앱이 한 번 더 걸러냅니다. (곡이 5개 미만인 라이브러리에서는 가능한 만큼만 제외)

### 반응형 레이아웃
- 모든 화면이 창 크기에 맞춰 재배치됩니다 (720x520 でも 정상 동작, 사이드바는 접을 수 있음)
- 긴 텍스트는 `…` 로 잘라서 표시하고, 버튼은 항상 보이는 위치에 배치
- egui의 `add_sized` 는 내부적으로 텍스트를 가운데 정렬하기 때문에
  `ui/common.rs` 의 `fixed_label()` 헬퍼(왼쪽 정렬 + 잘림)를 사용합니다

### 🏠 Home (AI 채팅)
- 앱의 기본 화면이며, **대화가 화면의 중심**입니다
- **프롬프트 한 줄**로 원하는 곡/영상을 요청하면 AI가 직접 찾아서 받습니다
  - 예: `J-POP 노래중 스파이에어 은혼 노래 중복안되게 받아줘.` / `2곡 찾아줘` / `현재 유튜브에서 가장 핫한 트렌드한 영상 받아줘`
- 흐름: 요청 → AI가 목록(JSON) 작성 → 항목마다 YouTube 검색 → 중복 제거 → 자동 다운로드
- **개수 슬라이더가 없습니다.** AI가 요청에 적힌 개수(예: "2곡")를 그대로 지키고, 없으면 알아서 정합니다
- **노래/영상 구분 없이** 동작합니다. 요청이 영상이면 mp4, 노래면 MP3 로 받습니다
- 대화형 UI (요청 / AI 답변), 중복 곡은 항상 자동으로 건너뜀, 예시 요청 클릭으로 입력
- 채팅으로 시작한 다운로드는 대화창 **오른쪽 위**에 제목·진행률로 표시됩니다
- ChatGPT처럼 **Enter 로 전송**, **Shift+Enter 로 줄바꿈**
- AI 계정: **Gemini / Codex / Claude**
  - Codex·Claude·Gemini 모두 브라우저 로그인(OAuth 2.0 + PKCE)으로 연결합니다. Gemini는 API 키 없이 동작합니다.
  - **로그인한 제공자가 자동으로 사용됩니다** (Codex 로그인 → Codex, Gemini 로그인 → Antigravity/Code Assist)
  - 계정별 **사용량 조회**, **모델 선택**, **기본 계정 지정**, **로그아웃**

### ⬇️ Downloader (변환 + 작업 큐)
- URL 직접 다운로드
  - YouTube / Instagram / TikTok / Douyin / Xiaohongshu URL 배치 입력
  - 유효 URL 개수 · 중복 · 잘못된 URL 실시간 분석
  - MP3 변환 (96/128/192/256/320 kbps · mp3/m4a/wav/flac)
  - 동영상 다운로드 (best/1080/720/480 · mp4/mkv/webm)
- 진행률 · ETA · 취소 · 작업 큐(기본 접힘 · `▾ 작업 큐` 로 펼침)
- yt-dlp / ffmpeg 자동 탐색 · 원클릭 설치

### 🤖 AI가 음악 파일을 컨트롤 (요청 종류는 AI가 판단)
요청 종류를 고를 필요가 없습니다. **AI가 프롬프트를 읽고 필요한 작업을 스스로 정합니다.**

| AI가 선택한 작업 | 하는 일 |
| --- | --- |
| **곡/영상 찾아서 받기** | 프롬프트대로 곡/영상을 찾아서 다운로드 |
| **파일 정리 · 태그** | 파일명 정리(`가수 - 제목`), ID3 태그(앨범/장르/무드/언어/연도) 작성, `장르/가수` 폴더로 자동 분류, **중복 파일은 `_중복` 폴더로 이동**(삭제하지 않음) |
| **재생 큐 만들기** | 라이브러리에서 요청에 맞는 곡을 골라 재생 큐 구성 |

- 예: `내 음악 파일 이름이랑 태그 정리하고 장르별로 분류해줘` → 파일 정리
- 예: `스파이어 은혼 곡 찾아서 받고 태그도 채워줘` → 받기 + 정리
- 파일 정리/태그 작업은 **계획을 먼저 보여주고 `정리 적용` 을 눌렀을 때만** 실행됩니다
- 태그는 `ffmpeg -c copy` 로 다시 인코딩 없이 기록됩니다
- **AI 자동 DJ**: Player 화면에서 켜면 곡이 끝날 때 AI가 다음 곡을 고릅니다. 최근 5곡은 다시 고르지 않습니다
- 대화창은 ChatGPT처럼 동작합니다: **Enter 로 전송**(Shift+Enter 로 줄바꿈), 답과 작업 결과가 대화로 남습니다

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

산출물: `target/release/muser.exe`

### 실행

```bash
cargo run --release
```

릴리스 빌드(`cargo build --release`)에서는 **CMD 창이 뜨지 않습니다**
(`#![windows_subsystem = "windows"]`). 디버그 빌드에서는 로그를 볼 수 있도록
콘솔이 유지됩니다.

다운로드 작업 중에도 콘솔 창이 나오지 않습니다. `yt-dlp` / `ffmpeg` 는
`CREATE_NO_WINDOW` 플래그로 실행되기 때문입니다.

## 외부 의존성

| 도구 | 용도 | 미설치 시 |
| --- | --- | --- |
| `yt-dlp` | YouTube 다운로드 · 스트리밍 주소 추출 | `Settings` 화면의 `yt-dlp 설치` 버튼으로 바로 설치 |
| `ffmpeg` | MP3 변환 · 영상 병합 · 스트리밍 디코딩 | 원본 오디오/영상으로 저장 (`Settings` 화면에서 설치 가능) |

### 자동 설치 (설치 권한 불필요)

`Settings` 화면의 **다운로드 도구** 영역에 상태가 표시됩니다.

- `yt-dlp 없음` → `yt-dlp 설치` 버튼 클릭
  - GitHub 배포판 `yt-dlp.exe` 를 앱 폴더의 `bin` 에 내려받습니다
  - 버전이 오래되면(`HTTP 403` 원인) `yt-dlp 업데이트` 로 최신판 교체
- `ffmpeg 없음` → `ffmpeg 설치` 버튼 클릭
  - 정적 빌드(gyan.dev)를 내려받아 `ffmpeg.exe` / `ffprobe.exe` 를 `bin` 에 배치

설치 위치는 `exe` 옆 `bin` → `resources/bin` → `%LOCALAPPDATA%\muser\bin`
순서로 탐색하며, `PATH` 에 설치된 것보다 **앱 폴더의 사본을 우선**합니다
(오래된 `yt-dlp` 가 YouTube 403 을 일으키는 것을 막기 위함). 예전 이름으로 설치한
`%LOCALAPPDATA%\y2mp3-rust\bin` 도 계속 인식합니다.

다운로드 실패 시에는 큐에 `yt-dlp` 가 출력한 **원인 메시지**가 그대로 표시됩니다.

## AI 연결 방법

1. Settings 화면 → `Gemini 로그인` / `Codex 로그인` / `Claude 로그인`
2. 브라우저가 자동으로 열립니다. 평소 쓰는 계정으로 로그인
3. 완료되면 표에 `로그인됨` 으로 표시되고 사용량·모델 선택이 활성화됩니다
4. 토큰은 `%APPDATA%\muser\settings.json` 에 저장되며, 만료 전 자동 갱신됩니다
   (업그레이드 시 `%APPDATA%\y2mp3-rust\settings.json` 을 자동으로 읽어옵니다)

**로그인한 제공자가 곧 자동으로 사용됩니다.** 방금 로그인한 계정이 기본 계정으로
지정되고 AI DJ(채팅)가 그 계정을 그대로 사용합니다.

- Codex(ChatGPT) 로그인 → Codex 응답 API 로 자동 접근
- Gemini 로그인 → Antigravity / Code Assist 로 자동 접근
- Claude 로그인 → Claude 응답 API 로 자동 접근

### Gemini 연결 (브라우저 로그인, API 키 불필요)

Gemini는 **Google 계정 브라우저 로그인만으로** 연결됩니다. API 키를 발급받을 필요가 없습니다.

1. Settings 화면 → `Gemini 로그인`
2. 브라우저에서 평소 쓰는 Google 계정으로 로그인
3. 완료되면 표에 `로그인됨` 으로 표시됩니다
4. 모델은 **`gemini-3.1-flash-lite`** 로 고정됩니다 (2026-05 GA, 저지연·저비용)

동작 방식:

- OAuth 2.0 + PKCE (Antigravity 공개 Desktop 클라이언트, loopback 콜백)
  - `GEMINI_OAUTH_CLIENT_ID` / `GEMINI_OAUTH_CLIENT_SECRET` 로 직접 만든 Desktop 클라이언트를 사용할 수 있습니다
- 토큰은 `cloudcode-pa.googleapis.com` / `daily-cloudcode-pa.googleapis.com` 의
  `v1internal:generateContent` 로 전송됩니다
- 요청에 Code Assist 공유 프로젝트 `rising-fact-p41fc` 를 포함해
  `SUBSCRIPTION_REQUIRED` (#3501) 를 피합니다
- API 키는 **고급 설정의 선택 사항**으로만 남아 있습니다

`gemini-2.0-flash` 는 2026년 6월 서비스 종료되었습니다. Gemini 계정의 모델은
설정을 불러올 때 항상 `gemini-3.1-flash-lite` 로 맞춰집니다.

### Codex / Claude 로그인 참고

- 리다이렉트는 `http://127.0.0.1:<random>/oauth2callback` (loopback) 를 사용합니다.
- 토큰 교환·갱신은 백그라운드 스레드에서 처리되고, 만료 2분 전에 자동 갱신됩니다.

### 모델 목록 (하드코딩 아님)

모델 목록은 **가능한 경우 제공자 API에서 직접 조회**합니다.

| 제공자 | 모델 목록 API |
| --- | --- |
| Codex | `GET https://chatgpt.com/backend-api/models` |
| Gemini | 고정 모델 `gemini-3.1-flash-lite` (Code Assist 프로젝트) |
| Claude | `GET https://api.anthropic.com/v1/models` |

Gemini OAuth 토큰은 모델 목록 API 대신 Code Assist의 고정 모델
(`gemini-3.1-flash-lite`)을 사용합니다.

Settings 화면의 계정 행에서:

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
| Gemini | 요청당 입력·출력 토큰 (Code Assist 프로젝트) |

Codex 는 플랜에 따라 `gpt-5-codex` 를 쓸 수 없는 경우가 있어서, 요청이 거부되면
`gpt-5` → `gpt-5-mini` → `codex-mini-latest` 순으로 자동 폴백하고,
성공한 모델을 계정 설정에 자동 저장합니다.

## Home (AI 채팅) 사용법

1. `Home` 화면에서 채팅창에 자연어로 입력합니다
   - 예: `아이유 밤편지 받아줘` / `2곡 찾아줘` / `프리텐더 받고 틀어줘`
2. **Enter** 로 전송합니다 (Shift+Enter 는 줄바꿈)
3. AI가 요청을 읽고 검색·다운로드·재생·정리 중 필요한 작업을 스스로 고릅니다
4. 진행 상황과 결과가 대화로 남고, 채팅으로 시작한 다운로드는 대화창 오른쪽 위에 진행률로 표시됩니다. 전체 작업 큐는 `Downloader` 화면의 `▾ 작업 큐` 에서 확인합니다

- 모델이 검색만 하고 끝내려 하면 앱이 다운로드까지 자동으로 이어서 실행합니다
- `받고 틀어줘` 는 다운로드가 끝나는 즉시 재생됩니다
- 파일 정리/태그 변경은 **계획을 먼저 보여주고 `정리 적용` 을 눌렀을 때만** 실행됩니다

## 글꼴 (한글 렌더링)

egui 기본 폰트는 라틴 문자만 지원해서 한글이 깨져 보입니다.
`src/fonts.rs` 가 실행 시점에 한글 capable 폰트를 자동으로 등록합니다.

우선순위:
1. `resources/fonts/` 에 번들된 폰트 (`KoreanFont.ttf`)
2. 시스템 폰트 — Windows `malgun.ttf`, macOS `AppleSDGothicNeo.ttc`, Linux `NotoSansCJK`
3. 이모지 `seguiemj.ttf`, 심볼 `seguisym.ttf` (화살표, 재생 버튼 등)

폰트를 직접 지정하고 싶으면 `resources/fonts/` 에 `.ttf` 를 넣으면 자동으로 우선 사용됩니다.

## 화면 바로가기

```bash
MUSER_TAB=home cargo run --release        # home | player | downloader | settings
MUSER_TAB=downloader cargo run --release
```

- `home` (기본): AI 채팅
- `player`: 플레이어
- `downloader`: MP3/동영상 변환과 작업 큐
- `settings`: 설정

## 프로젝트 구조

```text
muser/
├── Cargo.toml
└── src/
    ├── main.rs              # 앱 부트스트랩, 화면 라우팅, 백그라운드 워커 폴링
    ├── fonts.rs             # 한글/이모지 폰트 자동 등록
    ├── settings.rs          # JSON 설정 저장 (계정, 폴더, prefs)
    ├── library.rs           # 음악 폴더 스캔 + 디렉터리 트리
    ├── folders.rs           # 폴더 만들기·이름 바꾸기·지우기, 곡 옮기기, 가수별 나누기
    ├── player.rs            # rodio 재생 엔진
    ├── converter.rs         # yt-dlp / ffmpeg 다운로드·변환, URL 분석, 검색
    ├── deps.rs              # yt-dlp / ffmpeg 탐색 · 자동 설치
    ├── updater.rs           # GitHub Release 자동 업데이트
    ├── providers/
    │   ├── mod.rs           # 제공자 공통 타입 (chat / pick_song / usage)
    │   ├── oauth.rs         # OAuth 2.0 + PKCE, loopback 콜백 서버
    │   ├── gemini.rs        # Google OAuth + Code Assist (API 키 폴백)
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
릴리스 자산 이름이 `muser.exe` 와 동일하면 자동 교체되고, `.exe` / `.zip` 도 지원합니다.
