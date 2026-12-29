<div align="center">

# PrismShot

**Windows 11 GPU Screen Capture · Scrolling Stitcher · Screen Recorder · Annotation Studio**  
**Windows 11 기본 캡쳐 도구 대체 · 단독 실행 경량 올인원 캡쳐 & 녹화 유틸리티 (`v1.1.0`)**

![Platform](https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20(x64)-0078D4?style=flat-square)
![Language](https://img.shields.io/badge/Built%20with-Rust-343434?style=flat-square)
![UI](https://img.shields.io/badge/UI-Korean%20%2F%20English-343434?style=flat-square)
![Portable](https://img.shields.io/badge/Portable-Single%20EXE%20(No%20FFmpeg)-0078D4?style=flat-square)

<br/>

<img src="ui_preview_bar_ko.png" alt="PrismShot Floating Bar (Korean)" width="820" />

<img src="ui_preview_bar_en.png" alt="PrismShot Floating Bar (English)" width="820" />

</div>

---

## v1.1.0 업데이트 내용 / What's New in v1.1.0

- **녹화 지연 카운트다운 개선**: 설정한 지연 시간(`0 / 3 / 5 / 10초`)이 MP4·GIF 녹화 시 **영역 선택 직후**에 적용됩니다. 녹화 시작 전 `WDA_EXCLUDEFROMCAPTURE` 카운트다운 HUD가 표시되며, `Esc`로 깔끔하게 취소할 수 있습니다.
- **네이티브 Windows 11 다크 UI 개편**: `#202020 / #2B2B2B / #343434` 중립 차콜 톤, `1px #3E3E3E` 구분선, `#0078D4` 단일 포인트 컬러, 일관된 선 굵기의 모노크롬 Fluent 아이콘, 간결한 한국어/영문 문구로 정리했습니다. 편집기·기록 갤러리·도움말 창도 다크 타이틀바(`DWMWA_USE_IMMERSIVE_DARK_MODE`)를 적용했습니다.
- **업데이트 확인 및 블로그 링크**: `?` 도움말 창, 시스템 트레이 메뉴, 기록 갤러리·편집기 하단에 [Daily Utility Box](https://app-craft.blogspot.com/) 업데이트 확인 링크를 추가했습니다.

---

## 주요 기능 / Key Features

### 캡쳐 모드 (Capture Modes)
- **영역 캡쳐 (`Ctrl + Shift + 2` / `PrintScreen`)** — 다중 모니터 Freeze-Frame + 8배 픽셀 돋보기
- **창 캡쳐 (`Ctrl + Shift + 5`)** — DWM 그림자를 제외한 창 경계 자동 감지
- **자유형 올가미 캡쳐** — 자유 곡선 영역을 투명 배경 PNG로 저장
- **전체 화면 캡쳐 (`Ctrl + Shift + 1`)** — HDR → SDR GPU 톤매핑(PQ / scRGB) 지원
- **자동 · 수동 종스크롤 캡쳐 (`Ctrl + Shift + 3 / 4`)** — 고정 상·하단바/사이드바 자동 감지 및 이음매 보정
- **자동 · 수동 횡스크롤 캡쳐 (`Ctrl + Shift + 7`)** — 고정 열 자동 감지, `HWHEEL` + `Shift+휠` 폴백
- **지연 타이머 (`0 / 3 / 5 / 10초`)** — 캡쳐는 실행 전, MP4·GIF 녹화는 영역 선택 직후 카운트다운
- **색상 추출기 (`Ctrl + Shift + 6`)** — 8배 확대경 + HEX / RGB / HSL 복사

### 화면 녹화 (Screen Recording — No External FFmpeg)
- **MP4 화면 녹화 (`Ctrl + Shift + 8`)** — Windows Media Foundation H.264 + WASAPI 시스템 루프백 오디오(AAC)
- **애니메이션 GIF 녹화 (`Ctrl + Shift + 9`)** — 경량 루핑 GIF 생성
- **녹화 제외 플로팅 HUD** — 일시정지/재개 및 중지(`Esc` / `F9`)

### 주석 편집기 (Annotation Editor)
- **벡터 객체 재편집 (`V`)** — 도형·화살표·텍스트·말풍선·번호 배지 이동, 크기 조절, 색상 변경, 더블클릭 수정, `Delete` 삭제
- **편집 도구** — 사각형(`R`), 타원(`E`), 직선(`L`), 화살표(`A`), 펜(`P`), 형광펜(`H`), 텍스트(`T`), 말풍선(`Q`), 번호 배지(`N`), 모자이크(`M`), 블러(`B`), 스포트라이트(`S`), 자르기(`C`), 지우개(`X`)
- **그림자 배경 프레임** — 차분한 그라데이션 + 둥근 그림자 카드 프레임 토글
- **오프라인 OCR (`O`) & 표 OCR (`Ctrl + Shift + O`)** — Windows WinRT OCR 기반 한글/영문 및 탭 구분(TSV) 복사
- **QR / EAN-13 바코드 인식 (`Ctrl + Q`)** — 오프라인 디코딩 및 URL 열기
- **화면 고정 (Pin to Screen)** — 항상 위 참고창 (휠 크기, `Ctrl+휠` 투명도, `Ctrl+C` 복사)

### 편의성
- **플로팅 바** — 캡쳐 자동 제외(`WDA_EXCLUDEFROMCAPTURE`), 호버 시 단축키·설명 표시
- **한국어 / English 즉시 전환** — 재시작 없이 `KR / EN` 버튼 전환
- **캡쳐 기록 갤러리** — 최근 20개 썸네일 조회·편집·복사·고정
- **자동 저장 (`Pictures\PrismShot`) & Windows 시작 프로그램 등록**

---

## 다운로드 / Download

1. **[Releases v1.1.0](https://github.com/an-ethan/PrismShot/releases/tag/v1.1.0)** 페이지에서 **`PrismShot.exe`** 를 내려받습니다.
2. 별도 설치 없이 바로 실행할 수 있습니다 (`Windows 10 / 11 x64`).
3. 플로팅 바의 `?` 버튼에서 전체 단축키와 업데이트 확인 링크를 볼 수 있습니다.
4. 다른 무료 Windows 유틸리티: **[Daily Utility Box](https://app-craft.blogspot.com/)**

---

## 소스 빌드 / Build from Source

```bash
cargo test
cargo build --release
# Output: target/release/PrismShot.exe
```

## License

MIT License — see [LICENSE](LICENSE).
