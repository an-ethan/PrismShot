<div align="center">

# PrismShot

**Windows 11 GPU Screen Capture · Scrolling Stitcher · Screen Recorder · Annotation Studio**  
**Windows 11 기본 캡쳐 도구 완벽 대체 · 초경량 단독 실행(`2.6 MB`) 올인원 캡쳐 & 녹화 툴**

![Platform](https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20(x64)-0EA5E9?style=flat-square)
![Language](https://img.shields.io/badge/Built%20with-Rust-orange?style=flat-square)
![UI](https://img.shields.io/badge/UI-Korean%20%2F%20English-8B5CF6?style=flat-square)
![Portable](https://img.shields.io/badge/Portable-Single%20EXE%20(No%20FFmpeg)-10B981?style=flat-square)

<br/><br/>

<img src="ui_preview_bar_ko.png" alt="PrismShot Floating Bar (Korean)" width="820" />

<img src="ui_preview_bar_en.png" alt="PrismShot Floating Bar (English)" width="820" />

</div>

---

## 주요 기능 / Key Features

### 캡쳐 모드 (Capture Modes)
- **영역 캡쳐 (`Ctrl + Shift + 2` / `PrintScreen`)** — 3모니터 다중 디스플레이 지원 Freeze-Frame + 8배 픽셀 돋보기
- **창 캡쳐 (`Ctrl + Shift + 5`)** — DWM 그림자를 제외한 깔끔한 창 경계 자동 감지
- **자유형 올가미 캡쳐** — 원하는 모양 그대로 투명 배경 PNG 추출
- **전체 화면 캡쳐 (`Ctrl + Shift + 1`)** — HDR → SDR 실시간 GPU 톤매핑(PQ / scRGB) 지원
- **자동 · 수동 종스크롤 캡쳐 (`Ctrl + Shift + 3 / 4`)** — 고정 상/하단바 및 고정 좌/우 사이드바 자동 감지, 최적 이음매 컷 & 오버슈트 자동 복구
- **자동 · 수동 횡스크롤 캡쳐 (`Ctrl + Shift + 7`)** — 엑셀·노션 고정 열 자동 감지, `HWHEEL` + `Shift+휠` 자동 폴백으로 넓은 표/타임라인 스티칭
- **지연 타이머 (`0s → 3s → 5s → 10s`)** — 캡쳐에서 제외되는 플로팅 카운트다운 HUD
- **색상 추출기 (`Ctrl + Shift + 6`)** — 8배 확대경 + HEX / RGB / HSL 실시간 확인 및 원클릭 복사

### 화면 녹화 (Screen Recording — Zero External FFmpeg)
- **MP4 화면 녹화 (`Ctrl + Shift + 8`)** — Windows 내장 Media Foundation H.264 + WASAPI 시스템 루프백 오디오(AAC)
- **애니메이션 GIF 녹화 (`Ctrl + Shift + 9`)** — 공유하기 좋은 경량 루핑 GIF 즉시 생성
- **녹화 제외 플로팅 HUD** — 일시정지/재개 및 중지(`Esc` / `F9`)

### 주석 편집 스튜디오 (Annotation Studio)
- **벡터 객체 재편집 (`V`)** — 도형·화살표·텍스트·말풍선·번호 배지 클릭 선택, 이동, 크기 조절, 색상 변경, 더블클릭 텍스트 수정, `Delete` 삭제
- **풍부한 주석 도구** — 사각형(`R`), 타원(`E`), 직선(`L`), 화살표(`A`), 펜(`P`), 겹침 없는 형광펜(`H`), 텍스트(`T`), 말풍선(`Q`), 자동 번호 배지(`N`), 모자이크(`M`), 가우시안 블러(`B`), 스포트라이트 강조(`S`), 자르기(`C`), 지우개(`X`)
- **둥근 그림자 배경 프레임** — 원클릭으로 프레젠테이션용 그라데이션 + 둥근 그림자 카드 스타일 적용
- **오프라인 OCR (`O`) & 엑셀용 표 OCR (`Ctrl + Shift + O`)** — Windows 내장 WinRT OCR 기반 한글/영문 추출 및 탭 구분(TSV) 복사
- **QR 코드 / EAN-13 바코드 인식 (`Ctrl + Q`)** — 오프라인 디코딩 및 URL 바로 열기
- **화면 고정 (Pin to Screen)** — 항상 위 참고창 (휠 크기 조절, `Ctrl+휠` 투명도 조절, `Ctrl+C` 복사)

### 편의성 & 디자인 (UX & Localization)
- **다크 글래스 플로팅 바** — 캡쳐 시 자동 제외(`WDA_EXCLUDEFROMCAPTURE`), 마우스 호버 시 하단 안내 바에 풀네임 단축키 키캡 및 사용법 실시간 표시
- **한국어 / English 실시간 전환** — 플로팅 바·편집기 `KR/EN` 버튼으로 재시작 없이 즉시 전환
- **캡쳐 히스토리 갤러리** — 최근 20개 캡쳐 썸네일 조회 및 원클릭 편집·복사·고정
- **자동 저장 (`Pictures\PrismShot`) & Windows 시작 시 자동 실행** 지원

---

## 다운로드 및 실행 / Download & Quick Start

1. 우측 **[Releases](../../releases)** 페이지에서 **`PrismShot.exe`** 파일을 다운로드합니다.
2. 별도 설치나 런타임 없이 `PrismShot.exe`를 바로 실행하세요! (`Windows 10 / 11 x64` 단독 휴대 실행 지원)
3. 상단 플로팅 바의 `?` 버튼을 누르면 전체 단축키와 사용 가이드를 한눈에 볼 수 있습니다.

---

## 소스에서 빌드 / Build from Source

```bash
cargo test
cargo build --release
# Output: target/release/PrismShot.exe
```

## License

MIT License — see [LICENSE](LICENSE).
