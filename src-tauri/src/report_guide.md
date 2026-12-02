# sqltree 리포트 작성 가이드

리포트 = 조회 변수(params) + 데이터셋(datasets: 조회 SQL) + 템플릿(template: HTML + Jinja2) + CSS.
사용자는 sqltree의 "리포트" 화면에서 조회 변수를 입력하고 [조회]를 누르면, 데이터셋을 실행한 결과로 템플릿을 채운 HTML5 화면을 봅니다(인쇄·PDF·HTML·엑셀 내보내기 가능).

## 작업 순서 (권장)
1. list_connections → list_tables / describe_table 로 테이블 구조 확인
2. 데이터셋 SQL을 그 DB 문법으로 작성하고 test_dataset 으로 결과(컬럼·행) 확인
3. save_report 로 저장 (조회 변수·데이터셋·템플릿·CSS). 일부만 바꿀 때는 바꿀 항목만 보내면 됨
4. render_report 로 렌더링 오류·경고(없는 컬럼 등) 확인 → 고쳐서 다시 save_report
5. open_report 로 사용자 화면에 띄우기

## 조회 변수 (params)
`{ "name": "시작일", "label": "시작일", "kind": "date", "default": "month_start", "required": true }`
- name: 글자로 시작, 글자·숫자·_ (한글 가능). SQL에서는 `:name`, 템플릿에서는 `params.name`
- kind: text | number | date | datetime | select | multi(여러 개 선택) | bool
- default: 값 그대로, 또는 날짜 기본값 today, today-7, today+1, month_start, month_end, prev_month_start, prev_month_end, year_start. multi는 쉼표로 여러 값
- select / multi 의 선택 목록: `options: [{ "value": "A", "label": "A팀" }]` 또는 `options_sql: "SELECT code, name FROM dept ORDER BY name"` (첫 컬럼=값, 둘째=표시 이름)
- required: true면 비었을 때 조회하지 않음

## 데이터셋 (datasets)
`{ "name": "월별", "sql": "SELECT ...", "max_rows": 5000, "connection": "(선택) 다른 연결" }`
- 조회 문장(SELECT/WITH) 하나만. 변경 문장은 저장·실행되지 않음
- name: 템플릿에서 쓰는 이름 (글자로 시작, 글자·숫자·_). ds, params, report 는 쓸 수 없음
- 조회 변수는 `:이름` (JDBC 바인드 변수로 들어가므로 따옴표로 감싸지 말 것: `WHERE d >= :시작일`)
- multi 변수는 `IN (:부서)` 처럼 괄호 안에
- 선택 조건은 `[[ ... ]]`: 안의 변수가 비어 있으면 그 부분이 빠짐. 예: `WHERE 1=1 [[ AND dept = :부서 ]] [[ AND name LIKE :이름 ]]`
- 날짜 변수는 DATE/TIMESTAMP로 바인드됨. 끝 날짜를 포함하려면 `col < :끝일 + 1`(DB 문법에 맞게) 또는 `CAST(col AS DATE) <= :끝일`
- 컬럼 별칭은 템플릿에서 쓰기 쉬운 이름으로 (한글 가능: `SUM(amount) AS 매출`). Oracle/Tibero는 따옴표 없는 별칭이 대문자가 되므로 `AS "매출"` 처럼 따옴표 권장
- 숫자 컬럼은 템플릿에 숫자로 전달됨(합계·포맷 가능). max_rows 기본 5000 (넘으면 잘림, truncated=true)
- 한 번 조회한 데이터셋은 같은 연결·SQL·변수 값·max_rows면 앱이 기억한 결과를 다시 씀(앱을 끄면 사라짐). 사용자는 [새로 조회]로, render_report는 fresh=true로 새로 조회. 늘 바뀌는 데이터(실시간 현황 등)는 데이터셋에 `"no_cache": true`

## 템플릿 (Jinja2 문법, minijinja)
데이터셋마다 변수 하나: `월별.rows`(행 목록, 각 행은 컬럼명→값), `월별.first`(첫 행), `월별.count`, `월별.columns`, `월별.truncated`, `월별.error`. 같은 내용을 `ds.월별` / `ds["월별"]`로도 씀.
그 밖에 `params.시작일`, `report.name`, `report.description`, `now()` (현재 시각, now("%Y-%m-%d")).

```
<h1>{{ report.name }}</h1>
<p class="muted">{{ params.시작일 }} ~ {{ params.끝일 }} · 생성 {{ now() }}</p>
<div class="kpis">
  <div class="kpi"><span>매출 합계</span><b>{{ 월별.rows | sum(attribute='매출') | number }}</b></div>
  <div class="kpi"><span>주문 수</span><b>{{ 요약.first.주문수 | number }}</b></div>
</div>
{% for r in 상세.rows %}<tr><td>{{ r.고객 }}</td><td class="num">{{ r.금액 | number(0) }}</td></tr>{% endfor %}
{% if 상세.count == 0 %}<p class="empty">자료가 없습니다.</p>{% endif %}
```
- 값은 자동으로 HTML 이스케이프됨
- 음수 부호는 `-(x.값)` 처럼 괄호로 감쌀 것: `-x.값` 은 `(-x).값` 으로 해석되어 오류. 절댓값은 `x.값 | abs`
- 필터: `number(자릿수=0)` 천 단위 쉼표, `pct(자릿수=1)` 비율→% (0.123 → 12.3%), `date("YYYY.MM.DD HH:mm")` (YYYY·YY·MM·DD·HH·mm·ss), `sum(attribute='컬럼')`, `default('-')`, `abs`, `round(2)`, `length`, `groupby('컬럼')`, `selectattr`, `map(attribute='x')`, `first`, `last`, `sort(attribute='x', reverse=true)`, `tojson`
- 제어문: `{% for %}…{% else %}…{% endfor %}`, `{% if %}`, `{% set x = … %}`, `loop.index`, `{% macro %}`
- 템플릿의 `<script>`, onclick 같은 인라인 스크립트, 외부 리소스(http 이미지·폰트·CSS)는 실행·로드되지 않음 (보안 정책). `<meta>`·`<base>`는 제거됨. 이미지는 data: URL만 가능

## 차트·표 컴포넌트 (스크립트 없이 data- 속성으로)
```
<div data-chart="bar" data-ds="월별" data-x="월" data-y="매출,비용" data-title="월별 매출" data-height="260"></div>
<div data-chart="line" data-ds="일별" data-x="일자" data-y="주문수"></div>
<div data-chart="pie" data-ds="분류별" data-label="분류" data-value="매출"></div>
<div data-table data-ds="상세" data-cols="고객:고객명,지역,금액:주문 금액" data-total="금액" data-group="지역" data-sort data-page="50"></div>
```
- data-chart: bar | hbar(가로 막대) | stacked(누적 막대) | line | area | pie | donut
- data-x: 가로축 컬럼, data-y: 값 컬럼(여러 개는 쉼표 → 계열), pie/donut 은 data-label + data-value
- 선택 속성: data-title, data-height(px, 기본 260), data-format="number|pct", data-colors="#4e79a7,#f28e2b" (생략하면 기본 팔레트), data-limit(최대 항목 수, pie 나머지는 '기타')
- data-table: data-cols 는 "컬럼" 또는 "컬럼:표시 이름" (생략하면 전체), data-total: 합계 행을 붙일 숫자 컬럼, data-group: 그룹별 소계, data-sort: 머리글 클릭 정렬, data-page: 화면에서 한 번에 보일 행 수(인쇄 시에는 전부)
- 숫자 컬럼은 자동으로 오른쪽 정렬·천 단위 쉼표

## 상호작용 (필터·드릴다운·탭) — 스크립트 없이 속성으로
화면 안에서 데이터셋 행을 걸러 보고 다시 집계합니다 (DB에 다시 묻지 않음). 필터는 **같은 이름의 컬럼이 있는 모든** 차트·표·숫자에 함께 적용(교차 필터). 상호작용 리포트는 데이터셋을 상세 행(또는 일자×분류×상태처럼 잘게 묶은 행, 수천~수만 행)으로 두고 화면에서 data-agg로 집계하는 것이 좋음.
```
<div data-chips="분류" data-ds="상세"></div>                       분류 값 토글 버튼 (여러 개 선택)
<select data-filter="월" data-ds="상세" data-all="(전체)"></select>  드롭다운 하나 선택
<input data-search data-ds="상세" placeholder="검색">               그 데이터셋 행의 아무 칸이나 포함
<div data-active-filters></div>                                    적용 중 필터 + 해제 버튼
<b data-value="sum" data-ds="상세" data-col="금액"></b>              필터 반영 숫자: sum|count|avg|min|max|distinct, data-format=number|int|pct|compact
<span data-value="sum" data-ds="상세" data-col="금액" data-nofilter></span>   필터 무시(전체)
<div data-chart="bar" data-ds="상세" data-agg="sum" data-x="월" data-y="금액" data-drill></div>
<div data-chart="donut" data-ds="상세" data-agg="sum" data-label="분류" data-value="금액" data-drill></div>
<div data-table data-ds="상세" data-agg="sum" data-by="분류,상태" data-cols="분류,상태,건수,금액" data-order="금액 desc" data-drill="상태"></div>
<div data-tabs><section data-tab="추이">…</section><section data-tab="구성">…</section></div>
```
- data-agg="sum|count|avg|min|max": 차트는 data-x(파이는 data-label)로, 표는 data-by로 묶음. count는 "건수" 컬럼을 만듦
- data-order: value-desc, value-asc, label, 또는 "컬럼 desc"
- data-drill: 막대·점·조각·범례(차트)나 행(표)을 누르면 그 값으로 필터, 다시 누르면 해제. 값을 주면 그 컬럼으로(`data-drill="상태"`)
- 차트 범례를 누르면 그 계열 숨기기/보이기. 탭은 인쇄할 때 모두 펼쳐짐
- data-nofilter: 필터를 무시하는 컴포넌트

## 레이아웃·CSS
기본 스타일이 들어 있어서 CSS 없이도 깔끔하게 나옴. 쓸 수 있는 클래스:
- `.page`(A4 폭 용지), `.page-break`(인쇄 시 다음 쪽으로), `.no-print`, `.muted`, `.num`(숫자 오른쪽 정렬), `.empty`
- `.kpis` 안에 `.kpi`(span=이름, b=값, small=부가 설명) → 지표 카드 한 줄
- `.grid-2`, `.grid-3`: 2·3단 배치 (인쇄 시도 유지), `.card`: 테두리 상자
- `table.rp`: 기본 표 스타일 (thead 반복 인쇄, 줄무늬)
- `.badge`, `.badge.up`(초록), `.badge.down`(빨강)
- CSS 변수로 색 바꾸기: `--rp-accent`, `--rp-fg`, `--rp-muted`, `--rp-border`, `--rp-bg`, `--rp-card`, `--rp-up`, `--rp-down`
- 인쇄: `@page { size: A4; margin: 14mm }` 가 기본. 가로는 CSS에 `@page { size: A4 landscape }`

## 주의
- 운영(prd) 연결도 조회만 실행되지만, 큰 테이블은 WHERE·기간 조건으로 범위를 좁힐 것
- 저장할 때마다 이전 버전이 남아 사용자가 되돌릴 수 있음. 사용자가 편집 중인 리포트를 덮어쓰면 앱에 알림이 뜸
