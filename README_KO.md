# nungeum (눈금)

[English](README.md) · [릴리스](https://github.com/jongsu-king/nungeum/releases) · [변경 기록](CHANGELOG.md)

[![CI](https://github.com/jongsu-king/nungeum/actions/workflows/ci.yml/badge.svg)](https://github.com/jongsu-king/nungeum/actions/workflows/ci.yml)

AI 에이전트가 쓰는 과학 그래프·피팅 도구다. JSON으로 요청하면 JSON 보고와 그림(PNG, SVG, PDF)을 돌려준다. 실행 파일 하나이고, 명령줄이나 MCP 서버로 쓴다.

![여러 패널 예제](docs/panels.png)

*[examples/panels.json](examples/panels.json)으로 그렸다. 예제 데이터는 모두 합성한 것이다.*

**차례:** [왜 만들었나](#왜-만들었나) · [설치](#설치) · [처음 써 보기](#처음-써-보기) · [MCP 서버](#mcp-서버) · [파일 읽기](#파일-읽기) · [그림](#그림) · [피팅](#피팅) · [피크, 넓이, 값 읽기](#피크-넓이-값-읽기) · [데이터 처리 단계](#데이터-처리-단계) · [보고와 오류](#보고와-오류) · [정확도](#정확도) · [한계](#한계) · [개발](#개발)

## 왜 만들었나

그래프 코드를 쓰는 에이전트는 범례가 피크를 가렸는지, 단위가 빠졌는지, 피팅이 엉뚱한 답으로 갔는지 보지 못할 때가 많다. nungeum은 이 점을 중심에 두고 만들었다.

- **그림을 말로도 돌려준다.** 축 범위, 눈금, 점 수, 피팅 결과를 보고한다. 글자 겹침과 잘림, 데이터를 가린 범례, 빈 구간을 가로지른 선 등은 `diagnostics`로 알린다.
- **틀린 요청은 조용히 넘기지 않는다.** 모르는 옵션은 오류이고, 위치와 비슷한 이름을 알려 준다.
- **피팅은 의심할 이유를 함께 준다.** 표준오차, 수렴 여부, 매개변수 상관, 잔차의 무작위성을 검사해 `warnings`에 적는다.
- **원본을 지킨다.** `fit`과 `transform`은 읽은 파일을 덮어쓰지 않고, 보고에 SHA-256을 남긴다.
- **기본값이 학술지 한 단에 맞는다.** 폭 85 mm, 7 pt 산세리프, 300 dpi, 색각 이상을 고려한 색.

## 설치

[릴리스](https://github.com/jongsu-king/nungeum/releases)에서 운영체제에 맞는 압축 파일을 받아 푼다. 시스템에 글꼴이 하나 이상 있으면 된다.

| 운영체제 | 파일 이름 끝 |
|---|---|
| macOS, Apple 실리콘 | `aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `x86_64-apple-darwin.tar.gz` |
| Windows 64비트 | `x86_64-pc-windows-msvc.zip` |
| Linux 64비트 | `x86_64-unknown-linux-musl.tar.gz` |

코드 서명은 없다. macOS에서는 다운로드 표시를 지운다.

```bash
xattr -d com.apple.quarantine nungeum
```

Windows에서는 SmartScreen이 확인을 물을 수 있다. 체크섬은 각 릴리스의 `SHA256SUMS.txt`에 있다.

소스에서 빌드하려면 최신 안정판 Rust가 필요하다.

```bash
cargo build --release
```

실행 파일은 `target/release/nungeum`에 생긴다.

## 처음 써 보기

아래 명령은 `examples`가 있는 폴더에서 실행한다. `nungeum`은 `PATH`에 있어야 한다.

**1. 파일을 살펴본다.**

```bash
nungeum inspect examples/decay.csv
```

열마다 단위, 범위, 정렬 상태를 알려 주고, x로 쓸 만한 열, 파일을 읽은 방식, 앞뒤 행을 보여 준다.

**2. 그린다.** [examples/decay.json](examples/decay.json)의 내용이다.

```json
{
  "data": "decay.csv",
  "y": "PL intensity (a.u.)",
  "series": [
    {
      "type": "scatter", "x": "Time", "y": "PL", "yerr": "err", "label": "Film",
      "fit": {"model": "exp_decay", "annotate": true}
    }
  ],
  "output": ["out/decay.png", "out/decay.pdf"]
}
```

```bash
nungeum plot examples/decay.json
```

**3. 답에서 `ok`와 `diagnostics`를 읽는다.** `"ok": true`면 고칠 것이 없다.

### 명령

| 명령 | 하는 일 |
|---|---|
| `inspect 파일` | 열, 단위, 범위, 앞뒤 행 |
| `plot 요청` | 그림 그리기. `-o 파일`은 `output`보다 우선한다 |
| `fit 요청` | 피팅 |
| `peaks 요청` | 피크나 골 찾기 |
| `integrate 요청` | x 구간별 넓이 |
| `values 요청` | 주어진 x의 y, y가 어떤 값이 되는 x |
| `transform 요청` | 데이터 처리, CSV 저장 |
| `models [모델]` | 피팅 모델 목록, 또는 한 모델의 매개변수 |
| `schema 명령` | 요청의 JSON 스키마 |
| `guide` | 에이전트용 짧은 안내 |
| `mcp` | 표준 입출력 MCP 서버 |

`요청`은 JSON 파일, `{`로 시작하는 JSON, 또는 `-`(표준 입력)이다. 요청 파일 안의 상대 경로는 그 파일의 폴더가 기준이다. `--compact`를 붙이면 JSON을 한 줄로 낸다.

## MCP 서버

로컬 서버를 실행하는 MCP 클라이언트의 설정에 넣는다.

```json
{"mcpServers": {"nungeum": {"command": "/path/to/nungeum", "args": ["mcp"]}}}
```

도구는 `inspect`, `plot`, `fit`, `peaks`, `integrate`, `values`, `transform`, `models`, `guide`이고, 명령줄과 같은 JSON을 받는다. `plot`과 `fit`은 미리보기 그림도 돌려준다. 서버의 작업 폴더는 클라이언트가 정하므로 파일은 절대 경로로 적는다.

서버는 내 컴퓨터에서 돌고 네트워크 요청을 하지 않는다. 실행한 사용자의 권한으로, 요청에 적힌 파일을 읽고 `output`에 적힌 파일을 쓴다.

## 파일 읽기

구분자로 나뉜 텍스트는 설정 없이 읽는다. 쉼표, 탭, 세미콜론, 세로줄, 공백 구분과 소수점·소수 쉼표, UTF-8·UTF-16·Latin-1을 알아본다. 단위는 `Voltage (V)` 같은 열 이름이나 단위 행에서 가져온다. 장비가 적은 머리말, 첫 행들 오른쪽에 붙은 설정, 길이가 다른 열도 처리한다. JCAMP-DX는 숫자가 압축되지 않은 파일만 읽는다.

자동 판별이 틀리면 직접 정한다.

```json
{
  "data": {"file": "iv.csv", "delimiter": ",", "header": true, "skip_rows": 0, "decimal": "."},
  "series": [{"x": "Voltage", "y": "Light"}],
  "output": "out/iv.png"
}
```

### 엑셀

`.xlsx`, `.xlsm`, `.xlsb`, `.xls`, `.ods`를 바로 읽는다. 숫자 열이 두 개 이상인 첫 시트에서 제목, 설정값, 요약 행 사이의 표를 찾는다(숨긴 시트는 나중에 본다). 직접 고르려면 `sheet`(이름이나 번호)와 `range`(머리글 포함, `"A4:D29"`, `"B:D"`, `"4:29"`)를 적는다.

```json
{
  "data": {"file": "jv.xlsx", "sheet": "JV", "range": "A4:D29"},
  "series": [{"x": "Voltage", "y": "J", "label": "Film A"}],
  "output": "out/jv.png"
}
```

```bash
nungeum inspect examples/jv.xlsx --sheet JV
```

- 답의 `format`에 읽은 시트와 셀 범위가 있다. `notes`에는 다른 시트와 표, 읽지 않은 표 아래 행이 적힌다. 숫자를 쓰기 전에 둘 다 확인한다.
- "Film A", "Film B" 같은 제목 아래에 같은 열 이름이 반복되면 제목을 앞에 붙인다: `Film A J`, `Film B J`.
- 수식은 마지막으로 저장된 값을 읽는다. 프로그램이 쓰고 한 번도 계산하지 않은 수식은 값이 없으며, `notes`에 알린다.
- 날짜 열은 글자로 두고, 첫 행부터 지난 시간(초) 열을 더한다. 시각과 경과 시간은 초로 바꾼다.
- 암호가 걸린 파일은 읽지 않는다.

### 다른 방법

데이터를 요청 안에 넣을 수도 있다. `{"columns": {"x": [1, 2, 3], "y": [2.1, 3.9, 6.2]}}`처럼 쓰거나, 시리즈에 배열을 바로 적는다. `null`은 빠진 값이다. 파일이 여럿이면 `{"light": "a.csv", "dark": "b.csv"}`처럼 이름을 붙이고, 시리즈에서 `"data": "light"`로 부른다.

## 그림

![한글 라벨, 막대, 히스토그램, 이중 축](docs/korean.png)

*[examples/korean.json](examples/korean.json)*

### 시리즈

| `type` | 그리는 것 | 주요 항목 |
|---|---|---|
| `line`(기본) | 이은 선 | `x`, `y`, `marker`, `dash` |
| `scatter` | 점 | `x`, `y`, `yerr`, `xerr` |
| `bar` | 막대. 시리즈가 여럿이면 나란히 놓는다 | `x`가 글자면 항목 축 |
| `step` | x를 가운데에 둔 계단 | `x`, `y` |
| `area` | 0까지 채운 선 | `x`, `y` |
| `band` | 띠 | `ymin`, `ymax` |
| `histogram` | 히스토그램 | `x`, `bins`, `density` |
| `function` | x에 대한 식 | `expr`, `range` |
| `heatmap` | 색으로 채운 칸과 색 막대 | `x`, `y`, `z`, `colormap` |
| `contour` | 등고선과 그 사이를 채운 띠 | `x`, `y`, `z`, `levels` |

`heatmap`과 `contour`를 뺀 모든 시리즈에 `label`, `color`, `line_width`, `opacity`, `axis`(`"y2"`는 오른쪽 축), `scale`, `offset`(스펙트럼 쌓기), `transform`([데이터 처리 단계](#데이터-처리-단계))을 쓸 수 있다.

### 히트맵

![히트맵 두 개](docs/heatmap.png)

*[examples/heatmap.json](examples/heatmap.json), 합성 데이터*

```json
{
  "x": "Wavelength (nm)",
  "y": "Time (ns)",
  "z": {"label": "PL intensity (a.u.)", "min": 0, "max": 1},
  "series": [{"type": "heatmap", "data": "map.csv", "x": "Wavelength", "z": "*"}],
  "output": "out/map.png"
}
```

값은 세 가지 형태로 줄 수 있다.

| 데이터 | 요청 |
|---|---|
| 한 행에 점 하나 | `"x": "T", "y": "V", "z": "I"` |
| 열 이름이 위치인 표(`0 ns`, `2 ns`, …) | `"x": "Wavelength", "z": "*"`. 열 이름이 x축이면 `"x"` 대신 `"y"`를 적는다 |
| 요청 안의 행렬. 안쪽 배열 하나가 y 하나다 | `"x": [1, 2, 3], "y": [10, 20], "z": [[1, 2, 3], [4, null, 6]]` |

- `x`, `y`와 나란히 적는 `z`는 색 눈금이다. `label`, `min`, `max`, `scale`(`"log"`), 눈금, `format`을 받는다.
- 로그 눈금에는 0 이하인 값의 색이 없다. 기본은 비워 두고 경고한다. `"nonpositive": "lowest"`면 가장 낮은 색으로 칠하고, `"blank"`면 경고 없이 비워 둔다.
- `colormap`은 `viridis`(기본), `plasma`, `inferno`, `grayscale`, `coolwarm`이다. 뒤에 `-r`을 붙이면 뒤집고, 색 목록을 직접 줄 수도 있다. `coolwarm`은 값에 양수와 음수가 섞여 있으면 0을 가운데에 둔다.
- `show_values`는 칸마다 값을 적는다. `colorbar: false`는 색 막대를 뺀다.
- 위치가 글자면 항목 축이 된다. 간격이 고르지 않으면 점 사이 가운데에서 칸이 만난다. 빈 칸은 비워 두고, 같은 자리에 값이 여럿이면 평균을 쓰며 보고에 적는다.
- 격자를 이루지 않는 점들은 경고한다. `interpolate: true`면 점 사이를 채운다.
- 위에 선, 점, 주석을 겹쳐 그릴 수 있다.

### 등고선

![값을 적은 등고선과 흩어진 점으로 그린 등고선](docs/contour.png)

*[examples/contour.json](examples/contour.json), 합성 데이터*

```json
{
  "data": "process.csv",
  "series": [
    {"type": "contour", "x": "Temperature", "y": "Time", "z": "PCE", "levels": [5, 10, 15, 20], "level_labels": true},
    {"type": "scatter", "x": "Temperature", "y": "Time", "color": "black", "marker_size": 1.6}
  ],
  "output": "out/window.png"
}
```

- `contour`는 히트맵과 같은 데이터, `z` 눈금, `colormap`을 쓴다. `heatmap`에 `levels`를 주면 칸 위에 등고선을 겹친다.
- `levels`는 대략의 선 개수(기본 8)나 값 목록이다. `level_labels`는 다른 선이 지나지 않는 자리에 값을 적는다.
- 선 모양은 `color`, `line_width`, `dash`로 정한다. `line_width: 0`이면 띠만, `"fill": "none"`이면 선만 남는다. `color`가 없으면 선마다 검정과 흰색 중 잘 보이는 쪽을 쓴다.
- 격자를 이루지 않는 점은 삼각형(들로네)으로 이어 선형 보간하고, 점들 바깥은 그리지 않는다. 격자의 빈 자리는 `interpolate`가 `true`일 때만 채운다.
- 보고에는 값마다 선이 몇 개인지, 그중 닫힌 선이 몇 개인지 적는다.

### 축

축은 라벨만 적거나 객체로 적는다. 객체 항목은 `label`, `min`, `max`, `scale`(`"log"`), `tick_step`, `ticks`, `tick_labels`, `minor`, `format`(`".2f"`, `".1e"`, `"%"`), `invert`, `grid`다. 라벨이 없으면 열 이름과 단위를 쓴다.

### 라벨 표기

| 입력 | 결과 |
|---|---|
| `cm^{-2}` | cm⁻² |
| `E_{ads}` | E에 아래첨자 ads |
| `2\theta (\degree)` | 2θ (°) |
| `\AA`, `\mum` | Å, μm |
| `\textit{T}`, `\textbf{a}` | 기울임, 굵게 |

JSON에서는 역슬래시를 두 번 쓴다: `"2\\theta"`.

### 주석

`text`, `arrow`, `hline`, `vline`, `hspan`, `vspan`, `line`, `rect`가 있다. 위치는 축의 단위로 적고, `coords`를 받는 주석은 `"coords": "axes"`로 그림 영역의 비율을 쓸 수 있다.

```json
{
  "data": "iv.csv",
  "x": {"label": "Voltage (V)", "max": 1.2},
  "y": {"label": "Current density (mA cm^{-2})", "min": 0, "max": 25},
  "series": [
    {"x": "Voltage", "y": "Light", "label": "Light"},
    {"x": "Voltage", "y": "Dark", "label": "Dark", "dash": "dash"}
  ],
  "legend": "left",
  "annotations": [
    {"type": "vspan", "x1": 0.98, "x2": 1.06},
    {"type": "text", "x": 0.96, "y": 10, "anchor": "right", "text": "최대 전력"}
  ],
  "output": "out/annotated.png"
}
```

### 여러 패널

```json
{
  "preset": "double",
  "height": 65,
  "layout": {"cols": 2, "tags": true},
  "panels": [
    {"x": "Time (ns)", "y": "PL (a.u.)", "series": [{"data": "decay.csv", "x": "Time", "y": "PL"}]},
    {"x": "2\\theta (\\degree)", "y": "Intensity", "series": [{"data": "spectrum.csv"}]}
  ],
  "output": "out/two.png"
}
```

`layout`에는 `rows`, `cols`, `hgap`, `vgap`, `share_x`, `share_y`, `tags`가 있다. `row`, `col`, `rowspan`, `colspan`으로 패널을 직접 놓는다.

### 크기와 모양

| `preset` | 크기 | 글자 |
|---|---|---|
| `single`(기본) | 폭 85 mm | 7 pt |
| `double` | 폭 178 mm | 7 pt |
| `square` | 85 × 85 mm | 7 pt |
| `slide` | 254 × 143 mm | 16 pt |

`width`, `height`, `unit`, `dpi`는 프리셋보다 우선한다. `style`에는 `font`, `font_size`, `line_width`, `marker_size`, `axis_width`, `tick_length`, `tick_direction`, `frame`(`"open"`), `mirror_ticks`, `minor_ticks`, `grid`, `background`, `palette`가 있다. 색 묶음은 `okabe-ito`, `tol-bright`, `tol-muted`, `classic`, `grayscale`, `viridis`, `plasma`, `inferno`, `coolwarm`이거나 색 목록이다.

`legend`는 위치(`"best"`, `"top-left"`, `"outside-right"` 등)나 `false`다. 기본은 가장 빈 구석이고, 빈 구석이 없으면 y축을 늘려 자리를 만든다.

## 피팅

```json
{
  "data": "spectrum.csv",
  "model": "2 gaussian + linear",
  "range": [13, 16],
  "params": {"gaussian1_center": {"init": 14.1, "min": 14, "max": 14.2}},
  "output": "out/fit.png"
}
```

![기울어진 배경 위의 가우시안 두 개와 잔차](docs/fit.png)

`output`을 주면 데이터, 피팅 곡선, 성분, 잔차를 그린다. 시작값은 자동으로 추정하므로 `params`는 없어도 된다. 매개변수에는 시작값을 적거나 `init`, `min`, `max`, `fixed`를 가진 객체를 적는다.

| 모델 | 매개변수 |
|---|---|
| `constant`, `linear`, `poly2`, `poly3`, … | `c`; `intercept`, `slope`; 다항식 계수 |
| `gaussian` | `height`, `center`, `fwhm` |
| `lorentzian` | `height`, `center`, `fwhm` |
| `pseudo_voigt` | `height`, `center`, `fwhm`, `eta` |
| `exp_decay` | `y0`, `amplitude`, `tau` |
| `biexp_decay` | `y0`, `a1`, `tau1`, `a2`, `tau2` |
| `stretched_exp` | `y0`, `amplitude`, `tau`, `beta` |
| `power_law` | `amplitude`, `exponent` |
| `logistic` | `bottom`, `top`, `x0`, `k` |
| `hill` | `vmax`, `k`, `n` |
| `sine` | `y0`, `amplitude`, `frequency`, `phase` |
| `expr` | `expr`에 쓴 식의 이름들 |

모델은 `+`로 더하고 앞에 숫자를 붙여 반복한다: `"2 lorentzian + constant"`. 이때 매개변수 이름은 `lorentzian2_center`처럼 성분 이름이 붙는다. 그 매개변수를 가진 성분이 하나뿐이면 `center`처럼 짧게 써도 된다. `nungeum models "2 lorentzian + constant"`로 이름을 볼 수 있다.

합 모델의 상수 배경은 하나다. `"2 exp_decay + constant"`에서는 두 `y0`를 0에 고정하고 `constant1_c`만 피팅하며, 이를 알림에 적는다. `exp_decay`가 여러 개면 `biexp_decay`처럼 평균 수명도 보고한다.

직접 쓴 식:

```json
{
  "data": "decay.csv",
  "y": "PL",
  "model": "expr",
  "expr": "A*exp(-(x/tau)^b) + c",
  "params": {"A": 1, "tau": 20, "b": {"init": 1, "fixed": true}, "c": 0}
}
```

`yerr`에 1σ 불확도 열을 적으면 가중 피팅을 한다. 오차는 환산 카이제곱으로 보정하며, `absolute_sigma`가 `true`면 보정하지 않는다. `predict`에 x 값을 주면 그 점의 피팅값을 돌려준다.

광자 수나 검출기 계수처럼 센 값에는 `yerr`가 필요 없다. `"weights": "poisson"`은 점마다 기대되는 계수로 가중치를 주고, 이때 환산 카이제곱으로 모델이 맞는지 볼 수 있다.

```json
{
  "data": "spectrum.csv",
  "model": "2 gaussian + linear",
  "range": [13, 16],
  "weights": "poisson",
  "figure": {"y": {"label": "Counts", "scale": "log"}},
  "output": "out/counts.png"
}
```

`figure`로 그림의 모양을 바꾼다. `x`와 `y`(이름 또는 [축](#축) 객체), `title`, `legend`, `preset`, `width`, `height`, `unit`, `dpi`, `style`을 받는다. `weights`를 쓰면 아래 패널의 잔차는 불확도로 나눈 값이다.

### 결과 읽기

`nungeum fit '{"data": "examples/decay.csv", "y": "PL", "yerr": "err", "model": "exp_decay"}'`의 답을 줄인 것이다.

```text
"converged": true,
"params": {
  "tau": {"value": 21.37355626, "stderr": 0.2676, "ci95": [20.837783, 21.909329]}, …
},
"derived": {"half_life": {"value": 14.81502, "stderr": 0.1855}},
"stats": {"reduced_chi2": 0.78915152, "r2": 0.9982986061, …},
"warnings": []
```

- `converged`는 반드시 `true`여야 한다.
- `stderr`는 표준오차 1배, `ci95`는 95% 신뢰구간이다.
- `warnings`는 숫자를 의심할 이유다. 결과와 함께 전한다.
- R²가 높다고 모델이 맞는 것은 아니다. 잔차를 본다.
- `yerr`나 `weights`가 없으면 카이제곱은 y² 단위의 값이라 그것만으로는 뜻이 없다.

### 전역 피팅

여러 데이터를 한 번에 피팅하면서 일부 매개변수를 공유할 수 있다. 아래는 필름 세 개가 수명 두 개를 공유하고 진폭은 따로 갖는 예다([examples/global.json](examples/global.json), 합성 데이터).

```json
{
  "data": "decays.csv",
  "x": "Time",
  "model": "biexp_decay",
  "shared": ["tau1", "tau2"],
  "datasets": [{"y": "Film A"}, {"y": "Film B"}, {"y": "Film C"}],
  "output": "out/global.png"
}
```

![수명을 공유한 감쇠 곡선 세 개](docs/global.png)

- `shared`에 공유할 매개변수를 적는다. 나머지는 데이터마다 따로 피팅한다.
- `datasets`의 항목마다 `data`, `x`, `y`, `yerr`, `steps`, `range`, `label`, `params`를 따로 줄 수 있고, 빠진 것은 요청의 값을 쓴다. `expr`에 쓰는 온도처럼 데이터마다 아는 상수는 `params`에 `{"init": 300, "fixed": true}`로 적는다.
- `sharing_test`는 따로 피팅한 결과와 비교하고(F 검정, `absolute_sigma`면 카이제곱) 따로 구한 값도 보여 준다. `p`가 작으면 데이터들이 공유한 매개변수에서 서로 맞지 않는다는 뜻이고, 경고가 나온다.
- `yerr`가 없으면 y 값이 훨씬 큰 데이터가 결과를 좌우한다. 이때는 보고에 적는다.

## 피크, 넓이, 값 읽기

```json
{
  "data": "spectrum.csv",
  "steps": [{"op": "baseline"}, {"op": "smooth", "window": 9}],
  "options": {"min_prominence": 200}
}
```

`peaks`는 위치, 높이, 돌출도, 돌출도 절반에서의 폭을 돌려준다. `min_prominence`가 없으면 피크 주변의 잡음과 요동에서 문턱값을 정한다. 이 기본값은 가짜 피크를 줄이는 쪽이라 약한 피크를 놓칠 수 있고, 몇 개를 뺐는지 보고에 적는다. 다른 옵션은 `min_height`, `min_distance`, `max_peaks`, `valleys`다.

`integrate`는 `ranges`에 `[시작, 끝]` 구간 목록을 받아 사다리꼴 공식으로 적분한다.

`values`는 곡선에서 값을 읽는다. 아래는 0 V에서의 전류 밀도와 전류가 0이 되는 전압을 구한다.

```json
{"data": "iv.csv", "x": "Voltage", "y": "Light", "at": 0, "level": 0}
```

`at`과 `level`에는 숫자나 목록을, `y`에는 열 이름이나 목록을 준다. 만나는 곳을 측정한 순서대로 모두 적으므로 왕복 스캔은 양쪽 값이 나온다. 가장 높은 점과 낮은 점도 함께 준다. 점 사이의 값은 직선으로 구하므로 잡음이 크면 먼저 다듬거나 모델로 피팅한다.

## 데이터 처리 단계

시리즈에서는 `transform`, `fit`·`peaks`·`integrate`·`transform`에서는 `steps`에 적는다. 적은 순서대로 실행한다.

| `op` | 하는 일 | 옵션 |
|---|---|---|
| `crop` | x 구간만 남기기 | `min`, `max` |
| `filter` | 조건에 맞는 행만 남기기 | `expr` |
| `compute` | 식으로 새 열 만들기 | `expr`, `as`, `unit` |
| `scale` | 곱하고 더하기 | `factor`, `offset` |
| `smooth` | Savitzky–Golay, 이동 평균, 중앙값 | `method`, `window`, `order` |
| `baseline` | 배경 빼기 | `method`(`als`, `polynomial`, `linear`, `constant`), `lambda`, `p`, `order`, `regions` |
| `normalize` | 최댓값, 범위, 넓이, 합, 한 점의 값으로 정규화 | `method`, `at`, `range` |
| `derivative` | 1차·2차 미분 | `order` |
| `integrate` | 누적 적분 | |
| `interpolate` | 고른 x 간격으로 바꾸기 | `method`, `n` 또는 `step` |
| `sort` | 행 정렬. 기본은 x | `by`, `descending` |
| `drop_missing` | 빠진 값이 있는 행 버리기 | `columns` |
| `group` | 한 열의 값마다 한 행으로 묶어 평균과 편차 구하기 | `by`(열 이름 또는 목록) |

```json
{
  "data": "iv.csv",
  "steps": [
    {"op": "compute", "expr": "Voltage * Light", "as": "Power", "unit": "mW/cm2"},
    {"op": "filter", "expr": "Power > 0"}
  ],
  "output": "out/power.csv"
}
```

식 안에서 공백이나 기호가 있는 열 이름은 백틱으로 감싼다. 조건에는 `&&`, `||`, `!`나 `and`, `or`, `not`을 쓰고, `-20 < V < 20`처럼 이어 쓸 수도 있다.

단계가 만든 열은 다른 열처럼 `x`, `y`, `z`로 쓸 수 있다.

`group`은 반복 측정을 평균한다. 숫자 열은 이름 그대로 평균이 되고, `PCE_sd`는 표준편차(n − 1), `PCE_se`는 표준오차, `n`은 행의 수다.

```json
{
  "data": "batch.csv",
  "series": [
    {
      "type": "bar", "x": "Treatment", "y": "PCE", "yerr": "PCE_sd",
      "transform": [{"op": "group", "by": "Treatment"}]
    }
  ],
  "output": "out/batch.png"
}
```

## 보고와 오류

`plot`은 크기, 데이터 파일과 SHA-256, 패널별 축·범례 위치·시리즈를 돌려준다. `points_outside_axes`는 축 범위에 가려진 점의 수다. `diagnostics`에는 고칠 것(`warning`)과 알아 둘 것(`info`)이 담긴다.

| 대상 | 코드 |
|---|---|
| 글자 | `text_overlap`, `text_off_page`, `font_too_small`, `repeated_tick_labels`, `markup` |
| 범례와 주석 | `legend_on_data`, `legend_on_annotation`, `legend_too_big`, `no_legend`, `fit_text_on_data`, `annotation_on_data`, `annotation_outside` |
| 데이터 | `gap_in_data`, `missing_values`, `log_nonpositive`, `series_not_visible`, `level_not_reached`, `no_room_for_labels`, `nothing_to_draw`, `empty_series`, `empty_panel` |
| 모양 | `same_look`, `low_contrast`, `no_axis_label`, `unused_y2` |
| 피팅 | `fit_warning` |

`fit`은 숫자를 의심할 이유를 `warnings`에, 그림의 문제를 `diagnostics`에 적는다.

오류도 JSON이며, 위치와 가능하면 제안을 함께 준다.

```text
{"error": {"code": "column_not_found",
           "message": "no column named 'Lihgt'",
           "hint": "did you mean 'Light'? available columns: Voltage, Light, Dark",
           "at": "series[0].y"}}
```

종료 코드는 0 성공, 1 실패, 2 잘못된 요청이다.

## 정확도

**SciPy와 비교.** 합성 데이터로 피팅 6건(직선 위 가우시안 두 개, 상대·절대 오차를 쓴 가중 지수 감쇠, 유사 포크트, 로지스틱, 사인)을 `scipy.optimize.curve_fit`과 비교했다. 매개변수 차이는 표준오차의 1e-6배 이내, 표준오차 차이는 0.03% 이내였다. 로렌츠, 이중 지수, 늘어진 지수, 거듭제곱, 힐 모형도 무작위 곡선 40개씩 모두 200건이 같은 최솟값에 도달했고, 표준오차 차이는 0.05% 이내였다.

**전역 피팅과 SciPy 비교.** 합성 데이터 6건(데이터 2~6개)이 `scipy.optimize.least_squares`와 맞았다. 매개변수 차이는 표준오차의 1e-5배 이내, 표준오차 차이는 0.04% 이내였다. 공유가 옳은 경우를 400번 모의했을 때 `p`가 0.05보다 작은 비율은 5%였다.

**계수 가중과 최대가능도 비교.** 푸아송 잡음을 넣은 감쇠와 피크 120건에서, SciPy로 따로 찾은 최대가능도 해와 매개변수 차이가 표준오차의 1e-4배 이내였다. 환산 카이제곱의 평균은 1.00이었다.

**등고선과 matplotlib·SciPy 비교.** 합성 격자 4가지(안장점, 빠진 값, 로그 축)에서 선의 개수가 contourpy와 같고 위치도 파일의 반올림 범위에서 같았다. 채운 넓이의 차이는 패널의 1e-4 이내였다. 보간한 값은 `rescale=True`로 부른 `scipy.interpolate.griddata`와 색으로 구분할 수 있는 범위에서 같았다.

**실측 파일.**

- 엑셀 파일 36개(측정값, 수업 자료, 장비 목록): 숫자 셀 270만 개가 openpyxl로 읽은 값과 같았다. 어느 행까지 표로 볼지는 판단이므로 `range`를 확인한다.
- 태양전지 J-V 스캔 4개: 단락 전류, 개방 전압, 최대 전력이 장비가 파일에 적은 값과 0.2% 안에서 맞았다.
- XRD 스캔 4개: 다른 분석 프로그램이 찾은 피크 50개 중 43개를 기본 문턱값으로 0.05° 안에서 찾았다. 나머지는 대부분 약한 피크다. 가장 강한 피크를 네 스캔에서 함께 맞춘 전역 피팅은 SciPy와 같은 최솟값에 도달했다.
- 해양 수심별 수온 11,574개를 격자로 평균한 히트맵: 칸의 개수와 가장 차가운 칸, 가장 따뜻한 칸이 pandas 계산과 같았다.
- 발광 스펙트럼, 온도 기록, 프랑크-헤르츠, NMR 스펙트럼은 읽고 그리는 것까지 확인했다. 비교할 기준값은 없었다.

아직 초기 버전이다. 중요한 결과는 다른 프로그램으로도 확인한다.

## 한계

- 3D 그림이 없다.
- 히트맵이나 등고선은 패널마다 하나만 그린다. 보간은 선형이고 매끄럽게 다듬지 않는다.
- 엑셀은 읽기만 하고, 결과는 CSV로 저장한다.
- `.xlsb`는 같은 라이브러리로 읽지만 시험해 보지 않았다.
- 대화형 화면이 없다.
- 글자 배치는 내장된 Helvetica 폭으로 계산한다. 많이 다른 글꼴을 쓰면 보고뿐 아니라 그림도 확인한다.

## 개발

```bash
cargo test
```

CI가 Linux, macOS, Windows에서 시험을 돌린다. `v*` 태그를 올리면 릴리스 압축 파일을 빌드하고 초안을 만든다.

| 경로 | 내용 |
|---|---|
| `src/table.rs`, `src/sheet.rs` | 텍스트 파일, 엑셀 읽기 |
| `src/ops.rs` | 데이터 처리, 피크, 넓이 |
| `src/fit.rs` | 모델과 최소제곱 |
| `src/plot/` | 배치, 그리기, 점검, PNG·PDF |
| `src/api.rs` | 명령 |
| `src/mcp.rs`, `src/main.rs` | MCP 서버, 명령줄 |
| `src/guide.md` | 에이전트에게 보여 주는 안내 |

문제는 [Issues](https://github.com/jongsu-king/nungeum/issues)에 알려 주면 된다. 읽기 문제는 재현되는 작은 파일이 가장 도움이 된다. 비공개 내용은 먼저 지운다.

## 라이선스

MIT. [LICENSE](LICENSE)를 본다. 릴리스 압축 파일의 `THIRD_PARTY_LICENSES.txt`에 포함된 크레이트의 라이선스가 있다.
