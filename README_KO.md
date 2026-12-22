# nungeum (눈금)

[English](README.md)

AI 에이전트가 쓰는 과학 그래프·데이터 분석 도구. JSON으로 요청하면 JSON 보고와 그림(PNG, SVG, PDF)을 돌려준다. 실행 파일 하나이고, 명령줄과 MCP 서버로 쓴다.

![여러 패널 예제](docs/panels.png)

사람용 프로그램과 다른 점:

- **그림을 말로도 돌려준다.** 축 범위, 눈금, 시리즈별 점 수와 범위, 피팅 결과를 보고하고, 글자 겹침·잘림·범례가 데이터를 가림·축 밖의 점을 `diagnostics`로 알린다.
- **틀린 요청은 조용히 넘기지 않는다.** 모르는 옵션은 오류이고, 위치와 비슷한 이름을 알려 준다.
- **피팅은 의심할 이유를 함께 준다.** 표준오차, 수렴 여부, 매개변수 상관, 잔차의 무작위성을 검사해 `warnings`에 적는다.
- **원본을 지킨다.** `fit`과 `transform`은 읽은 데이터 파일을 덮어쓰지 않고, 보고에 파일의 SHA-256을 남긴다.

0.1.0은 초기 버전이다. 합성 데이터와 소수의 실측 파일(XRD, 태양전지 J-V, 발광 스펙트럼, 프랑크-헤르츠, 온도 기록, NMR)로 시험했다.

## 설치

[Releases](https://github.com/jongsu-king/nungeum/releases)에서 운영체제에 맞는 압축 파일을 받아 푼다. 코드 서명은 없다. macOS에서는 `xattr -d com.apple.quarantine nungeum`으로 다운로드 표시를 지우고, Windows에서는 SmartScreen이 확인을 물을 수 있다.

## 빌드

```bash
cargo build --release
```

실행 파일은 `target/release/nungeum`이다. 그림의 글자는 시스템 글꼴로 그린다.

## 명령줄

```bash
nungeum inspect examples/spectrum.csv
nungeum plot examples/panels.json
nungeum fit examples/fit.json
```

요청은 JSON 파일, `{`로 시작하는 JSON, 또는 `-`(표준 입력)이다. 파일 안의 상대 경로는 그 파일의 폴더를 기준으로 한다. 종료 코드는 0 성공, 1 실패, 2 잘못된 요청이다.

| 명령 | 하는 일 |
|---|---|
| `inspect` | 열, 단위, 범위, 앞뒤 행 요약 |
| `plot` | 그림. 선·산점·막대·계단·면적·띠·히스토그램·함수, 이중 축, 로그 축, 여러 패널, 주석 |
| `fit` | 피크, 감쇠, 다항식, 로지스틱, 사인, 이들의 합, 직접 쓴 식 |
| `peaks`, `integrate` | 피크 찾기, 구간 넓이 |
| `transform` | 자르기, 기준선, 평활, 정규화, 미분, 열 계산 등. CSV 저장 |
| `models`, `schema`, `guide` | 모델 목록, 요청 스키마, 예제가 있는 안내 |
| `mcp` | MCP 서버(표준 입출력) |

## MCP로 연결

MCP를 지원하는 프로그램의 설정에 넣는다.

```json
{"mcpServers": {"nungeum": {"command": "/path/to/nungeum", "args": ["mcp"]}}}
```

`plot`과 `fit`은 미리보기 PNG도 함께 돌려준다.

## 아직 없는 것

등고선·히트맵·3D 그림, Excel 파일 읽기, 대화형 화면, 여러 데이터의 동시(전역) 피팅.

## 시험

```bash
cargo test
```

`examples/`의 데이터는 모두 합성한 것이다. 라이선스는 MIT.
