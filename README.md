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
- **다크 / 라이트 테마**: 설정의 `화면 테마`나 사이드바 아래 ☀/🌙 버튼으로 바꿔요 (다시 켜도 기억)
- **AI 대화**: 처음엔 추천 요청 카드가 보이고, 대화는 말풍선으로 보여요 (오른쪽 클릭으로 복사)
- **다운로드**: 카드 화면, 도구가 없으면 바로 설치 버튼, 작업 목록은 항상 보이고 진행률 막대로 표시
- **설정**: 항목마다 카드로 나누고, 도구·버전 상태를 색 배지로 보여줘요
- 앱을 켜면 **Home**이 먼저 열립니다

### 🎵 플레이어
- 왼쪽에 **폴더 목록**, 가운데에 **고른 폴더의 곡 목록**을 보여줍니다 (플레이리스트 개념 없음, 폴더가 곧 목록)
  - 폴더를 누르면 그 폴더(하위 폴더 포함)의 곡만 나오고, 위쪽 경로(`내 음악 › 드라이브`)로 돌아갈 수 있어요
  - 빈 폴더도 목록에 보입니다
- **♥ 즐겨찾기 / 🕘 최근 들은 곡 / 🔥 많이 들은 곡**: 폴더 목록 위에 있는 세 가지 목록
  - 곡 옆 ♡를 누르거나, 곡을 끌어서 `♥ 즐겨찾기`에 놓으면 즐겨찾기에 들어가요
  - 최근 들은 곡과 많이 들은 곡은 각각 최대 50곡, 곡을 옮기거나 이름을 바꿔도 기록이 따라가요
- 곡마다 **길이**를, 폴더 제목 아래에 **전체 재생 시간**을 보여줘요 (처음 한 번 읽고 기억)
- 재생 중인 곡의 **앨범 표지**: 곡 파일 안의 표지를 먼저, 없으면 YouTube 썸네일

### 📁 폴더 관리
- **새 폴더 / 이름 바꾸기 / 지우기**: 폴더를 오른쪽 클릭하거나 `⋯ 폴더 관리` 메뉴에서
  - 폴더를 지워도 안의 곡은 지우지 않고 위 폴더로 옮깁니다. 음악이 아닌 파일이 있으면 지우지 않아요
- **곡 옮기기**: 곡을 체크해 `📁 폴더로 옮기기`, 또는 곡을 끌어서 왼쪽 폴더에 놓기
  - 같은 이름의 파일이 있으면 덮어쓰지 않고 `(2)` 를 붙입니다
- **곡 이름 바꾸기 / 휴지통으로 보내기**: 곡의 `⋯` 메뉴나 오른쪽 클릭, 여러 곡은 체크 후 `🗑 지우기` (휴지통에서 되살릴 수 있어요)
- **탐색기에서 끌어다 넣기**: 곡이나 폴더를 창에 끌어다 놓으면 지금 보고 있는 폴더로 복사해요 (원본은 그대로)
- **가수별로 나누기**: 태그나 `가수 - 제목` 파일명으로 가수를 찾아 가수 폴더로 옮깁니다
- **이 폴더 재생**: 폴더 하나만 재생 목록으로 틀기 (폴더를 두 번 클릭해도 됩니다)
- 재생 중인 곡을 옮겨도 그 자리부터 이어서 재생됩니다
- mp3 / m4a / aac / wav / ogg / flac 재생 (opus는 아직 재생 불가)
  - mp3·m4a·aac는 곡 길이를 정확히 읽고, 재생 막대로 원하는 위치로 옮길 수 있어요
- 재생 / 일시정지 / 이전 / 다음 / seek / 볼륨 / 정지
- **단축키**: Space 재생/일시정지 · ←/→ 5초 이동 · Ctrl+←/→ 이전/다음 곡 · ↑/↓ 볼륨 · Ctrl+F 곡 검색
- **키보드 미디어 키** (⏯ ⏭ ⏮ ⏹): 창이 뒤에 있어도 동작해요. `⚙ 재생 방식` 메뉴에서 끌 수 있어요
- **다시 켜면 이어서**: 볼륨, 재생 순서, 반복 방식, 보던 폴더, 마지막 곡과 위치를 기억해요 (곡은 멈춘 상태로 준비)
- 탐색기에서 파일을 바꾸고 창으로 돌아오면 목록을 자동으로 다시 읽어요
- 재생 순서(순서대로 / 셔플), 반복 동작 4종
- 검색(제목 · 파일명 · 폴더 경로), 제목순 / 최신순 정렬
- **재생 컨트롤은 하단 고정 패널**에 있어 창이 작아도 항상 보입니다
- **AI 자동 DJ**: 곡이 끝나면 AI가 다음 곡을 고르는 모드 (최근 5곡은 다시 고르지 않음)

### ▶ YouTube 바로 재생 (스트리밍)
- **Settings → 재생 방식 → YouTube 바로 재생**을 켜면 곡을 다운로드하지 않고 즉시 재생합니다
- `yt-dlp`가 오디오 스트림 주소를 찾고 `ffmpeg`가 바로 디코딩하므로 **파일이 저장되지 않습니다**
- YouTube 웹 플레이어를 거치지 않아 **YouTube 광고 없이** 노래가 바로 시작됩니다
- **영상 속 광고·스폰서 구간도 자동 스킵**: SponsorBlock 커뮤니티 데이터로 광고 읽기, 스폰서, 인트로/아웃트로 구간을 찾아 스트리밍 중에 건너뜁니다 (설정에서 끌 수 있음)
- 라이브러리에 이미 있는 곡은 다운로드 대신 로컬 파일로 재생합니다
- 채팅과 플레이어에 `YouTube 스트리밍 · 광고 없음` 또는 `광고 N구간 스킵` 표시가 나타납니다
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
- AI 계정: **Gemini · ChatGPT(Codex) · Claude**
  - Gemini: 무료 AI Studio API 키 (Google 로그인은 클라이언트 값을 넣은 빌드에서만)
  - ChatGPT: 브라우저 로그인. 내 ChatGPT 플랜의 사용량을 씁니다.
  - Claude: 이 PC에 설치된 Claude Code를 통해 내 구독으로, 또는 Claude Console API 키(유료)로
  - v0.1.5 이하에서 저장한 Codex·Claude 로그인은 앱을 켤 때 지워집니다.
  - **로그인한 제공자가 자동으로 사용됩니다** (Gemini 로그인 → Gemini Google 로그인)
  - Google이 계정 확인을 요구하면(`Verify your account to continue`) 설정에 **계정 확인하기** 버튼이 나타납니다. 확인을 마친 뒤 **다시 확인**을 누르면 됩니다.
  - 확인이 끝나지 않아도 **무료 AI Studio API 키**로 바로 쓸 수 있습니다 (결제 없음).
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
- GitHub Release 기반 자동 업데이트 (백그라운드에서 받아 두고 상단바에 "다시 시작" 버튼)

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

1. Settings 화면 → `Gemini 로그인`
2. 브라우저가 자동으로 열립니다. 평소 쓰는 계정으로 로그인
3. 완료되면 표에 `로그인됨` 으로 표시되고 사용량·모델 선택이 활성화됩니다
4. 토큰은 `%APPDATA%\muser\settings.json` 에 저장되며, 만료 전 자동 갱신됩니다
   (업그레이드 시 `%APPDATA%\y2mp3-rust\settings.json` 을 자동으로 읽어옵니다)

**로그인한 제공자가 곧 자동으로 사용됩니다.** 방금 로그인한 계정이 기본 계정으로
지정되고 AI DJ(채팅)가 그 계정을 그대로 사용합니다.

- Gemini 로그인 → Gemini (Google 로그인) 으로 자동 접근
- ChatGPT 로그인 → OpenAI Responses API 로 자동 접근 (내 ChatGPT 플랜 사용)

### Gemini 연결 (브라우저 로그인, API 키 불필요)

Gemini는 **Google 계정 브라우저 로그인만으로** 연결됩니다. API 키를 발급받을 필요가 없습니다.

1. Settings 화면 → `Gemini 로그인`
2. 브라우저에서 평소 쓰는 Google 계정으로 로그인
3. 완료되면 표에 `로그인됨` 으로 표시됩니다
4. 모델은 무료로 쓸 수 있는 Gemini 모델 중에서 고를 수 있고, 고른 모델은 저장됩니다 (기본 **`gemini-3.1-flash-lite`**)

#### Google이 계정 확인을 요구할 때

Google은 자동화된 사용이 감지된 계정에 `Verify your account to continue`
(`VALIDATION_REQUIRED`) 응답을 보냅니다. 이때 앱은:

- 로그인 직후 Google의 **계정 확인 페이지**를 브라우저로 엽니다
  (`기기/전화번호 확인` 또는 `셀피 촬영` 중 하나)
- 설정의 계정 카드에 **계정 확인하기** 버튼과 **다시 확인** 버튼을 보여줍니다

브라우저에서 확인을 마친 뒤 **다시 확인**을 누르면, 앱이 `loadCodeAssist`를
다시 호출해 무료 프리티어 사용 가능 여부를 새로 확인합니다. 확인이 끝나면
같은 OAuth 로그인 그대로 Gemini를 쓸 수 있습니다.

> Google이 일부 클라이언트의 무료 Gemini Google 로그인을 종료했기 때문에,
> 계정 확인 후에도 `UNSUPPORTED_CLIENT`가 나올 수 있습니다.
> 그 경우에도 **무료 AI Studio API 키**로 계속 사용할 수 있습니다.

#### 무료 API 키로 연결 (대체 경로)

1. Settings → AI 계정 → **Gemini API 키로 연결 (무료)**
2. **무료 키 발급** → AI Studio에서 Google 로그인 → **Create API key**
3. `AIza...` 키를 복사해 붙여넣고 **API 키로 연결**

API 키는 결제 정보 없이 무료 한도로 동작하고, 앱이 키로 실제 호출 가능한
무료 모델만 골라 보여줍니다.

동작 방식:

- OAuth 2.0 + PKCE (Desktop 클라이언트, loopback 콜백)
  - 클라이언트 ID·시크릿은 소스에 넣지 않습니다. 릴리스 빌드는 Actions 시크릿
    `GEMINI_OAUTH_CLIENT_ID` / `GEMINI_OAUTH_CLIENT_SECRET` 를 빌드할 때 넣습니다
  - 같은 이름의 환경 변수를 실행할 때 지정하면 직접 만든 Desktop 클라이언트를 쓸 수 있습니다
  - 둘 다 없으면 Google 로그인은 꺼지고 API 키 로그인만 됩니다
- 토큰은 Google의 무료 Gemini OAuth 게이트웨이인
  `daily-cloudcode-pa.googleapis.com` 의 `v1internal:loadCodeAssist` /
  `v1internal:generateContent` 로 전송됩니다
  - Google이 무료 개인 계정 OAuth를 Antigravity 클라이언트에만 허용하므로
    요청 메타데이터는 `{ "ideType": "ANTIGRAVITY" }` 를 씁니다 (화면에는
    `Gemini (Google 로그인)` 으로 표시)
  - 프로젝트가 없으면 `onboardUser` 로 관리 프로젝트를 만들고,
    그래도 없으면 공유 프로젝트 `rising-fact-p41fc` 를 씁니다
- Google이 돌려주는 `VALIDATION_REQUIRED` / `UNSUPPORTED_CLIENT` /
  `SUBSCRIPTION_REQUIRED` 는 원문 JSON 대신 다음 행동과 함께 보여줍니다
  - `VALIDATION_REQUIRED` → **계정 확인하기** 링크
  - `UNSUPPORTED_CLIENT` / `SUBSCRIPTION_REQUIRED` → 무료 API 키 안내
- API 키는 **무료 대체 경로**로 설정에 있습니다

`gemini-2.0-flash` 는 2026년 6월 서비스 종료되었습니다. Gemini 계정의 모델은
설정을 불러올 때 항상 `gemini-3.1-flash-lite` 로 맞춰집니다.

### ChatGPT 로그인 (Codex와 같은 플랜)

OpenAI가 오픈소스·로컬 앱용으로 공개한
[Sign in with ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source) 방식입니다.

1. Settings 화면 → `ChatGPT로 계속하기 (Codex)`
2. 브라우저에서 로그인하고 플랜 사용을 허용
3. 사용량 확인과 앱별 한도는 계정 카드의 **사용량 관리** (ChatGPT 설정)에서 합니다

- 첫 로그인 때 OpenAI가 이 앱에 클라이언트 ID를 발급합니다. 시크릿은 없고, Codex CLI의 ID를 빌려 쓰지 않습니다
- 리다이렉트는 `http://127.0.0.1:<random>/auth/callback` (loopback) 입니다
- 액세스 토큰은 1시간이라 만료 2분 전에 자동 갱신합니다

### Claude 구독 (Claude Code)

`설치된 Claude Code로 연결 (구독)`을 누르면 앱이 이 PC의 공식 [Claude Code](https://code.claude.com/docs/en/setup)에
질문을 넘기고 답만 받습니다. 로그인은 Claude Code가 직접 하고, 이 앱은 토큰을 보거나 저장하지 않습니다.
사용량 한도는 Claude Code와 같이 씁니다. 파일·명령 도구는 모두 끄고 부릅니다.

### Claude API 키

Anthropic은 다른 앱이 claude.ai(Pro·Max) 로그인을 직접 제공하는 것을
[허용하지 않습니다](https://code.claude.com/docs/en/legal-and-compliance). Claude Code 없이 쓰려면 API 키로 연결합니다.
요금은 구독과 별개로 쓴 만큼 나가며, 기본 모델은 가장 저렴한 축인 `claude-haiku-5-5` 입니다.

### 모델 목록 (하드코딩 아님)

모델 목록은 **가능한 경우 제공자 API에서 직접 조회**합니다.

| 제공자 | 모델 목록 API |
| --- | --- |
| ChatGPT | `GET https://api.openai.com/v1/models` |
| Claude Code | `haiku` / `sonnet` / `opus` (실제 모델은 Claude Code가 고름) |
| Gemini | 무료 모델 중 선택 (기본 `gemini-3.1-flash-lite`) |
| Claude | `GET https://api.anthropic.com/v1/models` |

Gemini OAuth 토큰은 모델 목록 API 대신 앱에 내장된 무료 모델 목록
(`gemini-3.1-flash-lite` 등)을 사용합니다.

Settings 화면의 계정 행에서:

- **모델 새로고침** — 해당 계정의 모델 목록을 다시 조회
- **사용 가능 확인** — 각 모델에 실제로 최소 요청을 보내서
  `사용 가능` / `사용 불가` 를 표시 (플랜/롤아웃에 따라 계정마다 다릅니다)

### 사용량 표시 기준

| 제공자 | 표시 내용 |
| --- | --- |
| ChatGPT | 요청당 토큰 (남은 양은 ChatGPT 설정에서 확인) |
| Claude Code | 요청당 토큰 |
| Claude API | 분당 토큰/요청 한도 **사용률 %** (1분마다 초기화) · 요청당 토큰 |
| Gemini | 요청당 입력·출력 토큰 (로그인한 프로젝트 기준) |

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
    ├── audio_file.rs        # mp3·m4a·aac 디코더 (곡 길이, 정확한 위치 이동, 앨범 표지)
    ├── song_lengths.rs      # 곡 길이를 백그라운드로 읽고 기억
    ├── media_keys.rs        # 키보드 미디어 키 (Windows)
    ├── converter.rs         # yt-dlp / ffmpeg 다운로드·변환, URL 분석, 검색
    ├── deps.rs              # yt-dlp / ffmpeg 탐색 · 자동 설치
    ├── updater.rs           # GitHub Release 자동 업데이트
    ├── providers/
    │   ├── mod.rs           # 제공자 공통 타입 (chat / pick_song / usage)
    │   ├── oauth.rs         # OAuth 2.0 + PKCE, loopback 콜백 서버
    │   ├── gemini.rs        # Google OAuth + Gemini 무료 경로 (API 키 폴백)
    │   ├── codex.rs         # ChatGPT 로그인 + Responses API
    │   └── claude.rs        # Claude API 키 + Messages API
    └── ui/
        ├── common.rs        # 색상 상수
        ├── player_tab.rs
        ├── convert_tab.rs
        ├── ai_tab.rs
        └── settings_tab.rs
```

## 자동 업데이트

`updater.rs` 가 공개 배포 저장소 [bgm5768/y2mp3-rust-releases](https://github.com/bgm5768/y2mp3-rust-releases) 의 Releases 를 켤 때와 6시간마다 확인하고, 새 버전이 있으면 받아서 SHA-256 을 확인한 뒤 실행 파일을 교체해 둡니다. 준비되면 상단바에 "업데이트 준비됨 · 다시 시작" 버튼이 뜨고, 누르지 않아도 다음에 켤 때 새 버전으로 켜집니다.
소스 저장소를 비공개로 돌려도 업데이트가 되도록, 배포 파일만 공개 저장소에 따로 올립니다. 0.1.6 이하는 소스 저장소를 확인하고 스스로 업데이트하지 못하므로, 새 버전을 한 번 직접 받아야 합니다.

새 버전 내는 법:

1. `Cargo.toml` 버전을 올리고 같은 번호의 태그(`v0.1.7`)를 push 합니다. 번호가 다르면 빌드 전에 멈춥니다.
2. `Build and release` 워크플로가 끝나면 파일을 배포 저장소로 옮깁니다. 이때부터 앱이 새 버전을 봅니다.

       gh release download v0.1.7 -R bgm5768/y2mp3-rust -D dist
       gh release create v0.1.7 dist/muser.exe dist/muser.exe.sha256 dist/muser-0.1.7.zip -R bgm5768/y2mp3-rust-releases --title v0.1.7 --notes "바뀐 점"

Actions 시크릿 `RELEASES_TOKEN`(y2mp3-rust-releases 저장소만 `Contents: Read and write` 권한을 준 fine-grained 토큰)을 등록하면 2번도 자동으로 됩니다.

자동 업데이트는 릴리스 자산 중 `muser.exe` 만 받으므로 이 이름을 바꾸면 안 됩니다.

## 라이선스

[MIT](LICENSE)
