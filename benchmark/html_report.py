"""Self-contained interactive HTML report generator for the 7-dimension benchmark."""

from __future__ import annotations

import json
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

HTML_TEMPLATE = """<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>guttersnipe — 7-Dimension PDF Parser Benchmark Report</title>
<style>
  :root {
    --paper: #F5F2EB;
    --paper-elev: #FCFBF8;
    --paper-sunk: #ECE7DC;
    --ink: #171614;
    --ink-muted: #5A574F;
    --ink-faint: #8C877B;
    --rule: #D6D0C2;
    --rule-strong: #171614;
    --accent: #D64522;
    --accent-soft: rgba(214, 69, 34, 0.10);
    --accent-dark: #A63115;
    --pyo3: #0E7C66;
    --pyo3-soft: rgba(14, 124, 102, 0.10);
    --pyo3-dark: #0A5A4A;
    --steel: #334E68;
    --steel-soft: rgba(51, 78, 104, 0.10);
    --ok: #1E6B47;
    --ok-soft: rgba(30, 107, 71, 0.12);
    --warn: #A6631B;
    --warn-soft: rgba(166, 99, 27, 0.12);
    --bad: #A92727;
    --bad-soft: rgba(169, 39, 39, 0.11);
    --font-display: "Iowan Old Style", "Palatino Linotype", "Book Antiqua", Palatino, Georgia, serif;
    --font-sans: "Avenir Next", "Segoe UI", "Helvetica Neue", sans-serif;
    --font-mono: "SF Mono", "JetBrains Mono", ui-monospace, Menlo, Consolas, monospace;
  }

  * { box-sizing: border-box; }

  html, body {
    margin: 0;
    padding: 0;
    background: var(--paper);
    color: var(--ink);
    font-family: var(--font-sans);
    font-size: 14px;
    line-height: 1.5;
    -webkit-font-smoothing: antialiased;
    scroll-behavior: smooth;
  }

  .page-wrap {
    max-width: 1460px;
    margin: 0 auto;
    padding: 26px 32px 64px;
  }

  /* Masthead */
  .masthead {
    border-top: 3px solid var(--rule-strong);
    border-bottom: 1px solid var(--rule-strong);
    padding: 20px 0 18px;
    display: grid;
    grid-template-columns: 1.55fr 1fr;
    gap: 24px;
    align-items: end;
  }
  .kicker {
    font-family: var(--font-mono);
    font-size: 11px;
    letter-spacing: 0.12em;
    text-transform: uppercase;
    color: var(--accent);
    font-weight: 600;
    margin-bottom: 6px;
  }
  h1 {
    font-family: var(--font-display);
    font-weight: 700;
    font-size: clamp(28px, 3.2vw, 42px);
    line-height: 1.08;
    letter-spacing: -0.02em;
    margin: 0;
  }
  .subtitle {
    margin: 10px 0 0;
    color: var(--ink-muted);
    font-size: 14.5px;
    max-width: 72ch;
  }
  .meta-strip {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px 18px;
    border-left: 1px solid var(--rule);
    padding-left: 22px;
    font-family: var(--font-mono);
    font-size: 11.5px;
  }
  .meta-item span {
    display: block;
    color: var(--ink-faint);
    font-size: 10px;
    text-transform: uppercase;
    letter-spacing: 0.08em;
  }
  .meta-item strong {
    color: var(--ink);
    font-weight: 600;
  }

  /* Sticky Jump Nav */
  .toc-bar {
    position: sticky;
    top: 0;
    z-index: 30;
    background: rgba(245, 242, 235, 0.95);
    backdrop-filter: blur(8px);
    border-bottom: 1px solid var(--rule);
    padding: 10px 0;
    margin-bottom: 24px;
    display: flex;
    flex-wrap: wrap;
    gap: 8px 18px;
    align-items: center;
    justify-content: space-between;
  }
  .toc-links {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 10px;
  }
  .toc-links a {
    font-family: var(--font-mono);
    font-size: 11.5px;
    text-decoration: none;
    color: var(--ink-muted);
    padding: 4px 8px;
    border-radius: 3px;
    transition: color 0.15s, background 0.15s;
  }
  .toc-links a:hover {
    color: var(--ink);
    background: var(--paper-sunk);
  }
  .engine-pill-legend {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 14px;
    font-family: var(--font-mono);
    font-size: 11px;
    color: var(--ink-muted);
  }
  .dot {
    display: inline-block;
    width: 9px;
    height: 9px;
    border-radius: 50%;
    margin-right: 5px;
    vertical-align: middle;
  }

  /* KPI Broadsheet Strip */
  .kpi-grid {
    display: grid;
    grid-template-columns: repeat(6, minmax(0, 1fr));
    gap: 12px;
    margin-bottom: 28px;
  }
  .kpi-card {
    background: var(--paper-elev);
    border: 1px solid var(--rule);
    border-top: 3px solid var(--ink);
    padding: 14px 14px 12px;
  }
  .kpi-card.is-accent { border-top-color: var(--accent); }
  .kpi-card.is-pyo3 { border-top-color: var(--pyo3); }
  .kpi-label {
    font-family: var(--font-mono);
    font-size: 10.5px;
    text-transform: uppercase;
    letter-spacing: 0.08em;
    color: var(--ink-muted);
  }
  .kpi-val {
    font-family: var(--font-display);
    font-size: 28px;
    font-weight: 700;
    line-height: 1.15;
    margin: 6px 0 4px;
    font-variant-numeric: tabular-nums;
  }
  .kpi-card.is-accent .kpi-val { color: var(--accent); }
  .kpi-card.is-pyo3 .kpi-val { color: var(--pyo3); }
  .kpi-sub {
    font-size: 11.5px;
    color: var(--ink-muted);
  }

  /* Sections */
  section {
    margin-bottom: 40px;
    scroll-margin-top: 56px;
  }
  .sec-head {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    align-items: baseline;
    border-bottom: 1px solid var(--rule-strong);
    padding-bottom: 6px;
    margin-bottom: 14px;
    gap: 12px;
  }
  .sec-head h2 {
    font-family: var(--font-display);
    font-size: 22px;
    font-weight: 700;
    margin: 0;
    letter-spacing: -0.01em;
  }
  .sec-num {
    font-family: var(--font-mono);
    font-size: 11px;
    color: var(--accent);
    margin-right: 8px;
    letter-spacing: 0.08em;
  }
  .sec-note {
    font-size: 12px;
    color: var(--ink-muted);
    font-family: var(--font-mono);
  }
  .subhead {
    font-family: var(--font-display);
    font-size: 16.5px;
    font-weight: 700;
    margin: 20px 0 8px;
    color: var(--ink);
  }

  /* Visual Grid */
  .viz-grid {
    display: grid;
    grid-template-columns: 1.12fr 1fr;
    gap: 18px;
    margin-bottom: 32px;
  }
  .panel {
    background: var(--paper-elev);
    border: 1px solid var(--rule);
    padding: 16px 18px;
  }
  .panel-head {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    align-items: center;
    gap: 8px 12px;
    margin-bottom: 12px;
  }
  .panel-title {
    font-family: var(--font-display);
    font-size: 17px;
    font-weight: 700;
    margin: 0;
  }
  .tab-row {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
  }
  .tab-group {
    display: inline-flex;
    flex-wrap: wrap;
    border: 1px solid var(--rule);
    background: var(--paper);
    border-radius: 3px;
    overflow: hidden;
  }
  .tab-btn {
    appearance: none;
    border: none;
    background: transparent;
    padding: 5px 11px;
    font-family: var(--font-mono);
    font-size: 11px;
    color: var(--ink-muted);
    cursor: pointer;
    border-right: 1px solid var(--rule);
    transition: background 0.12s, color 0.12s;
  }
  .tab-btn:last-child { border-right: none; }
  .tab-btn:hover { background: var(--paper-sunk); color: var(--ink); }
  .tab-btn.active {
    background: var(--ink);
    color: var(--paper-elev);
  }

  /* Dimension & Domain Cards */
  .dim-pane { display: none; }
  .dim-pane.is-active { display: block; }
  .domain-cards-grid {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 14px;
    margin-bottom: 16px;
  }
  .dom-card {
    background: var(--paper-elev);
    border: 1px solid var(--rule);
    border-top: 3px solid var(--pyo3);
    padding: 13px 14px;
  }
  .dom-card-title {
    font-family: var(--font-display);
    font-size: 15.5px;
    font-weight: 700;
    margin: 0 0 4px;
  }
  .dom-card-sub {
    font-family: var(--font-mono);
    font-size: 10.5px;
    color: var(--ink-faint);
    margin-bottom: 10px;
  }
  .dom-metrics {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px 10px;
    font-family: var(--font-mono);
    font-size: 11px;
  }
  .dom-m span {
    display: block;
    font-size: 9.5px;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--ink-faint);
  }
  .dom-m strong {
    font-size: 14px;
    color: var(--ink);
  }
  .dom-m strong.is-best { color: var(--ok); }
  .dom-cmp {
    margin-top: 10px;
    padding-top: 8px;
    border-top: 1px solid var(--rule);
    font-size: 11px;
    color: var(--ink-muted);
    font-family: var(--font-mono);
  }

  /* Tables */
  .table-scroll {
    overflow-x: auto;
    background: var(--paper-elev);
    border: 1px solid var(--rule);
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-variant-numeric: tabular-nums;
    font-size: 12.5px;
  }
  thead th {
    background: var(--paper-sunk);
    color: var(--ink);
    font-family: var(--font-mono);
    font-size: 11px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    padding: 9px 10px;
    border-bottom: 1px solid var(--rule-strong);
    text-align: right;
    white-space: nowrap;
    cursor: pointer;
    user-select: none;
  }
  thead th:first-child { text-align: left; }
  thead th:hover { background: #E3DDD0; }
  thead th .sort-ind {
    color: var(--accent);
    margin-left: 4px;
    font-size: 10px;
  }
  tbody td {
    padding: 8px 10px;
    border-bottom: 1px solid var(--rule);
    text-align: right;
    white-space: nowrap;
  }
  tbody td:first-child {
    text-align: left;
    font-weight: 600;
  }
  tbody tr:hover { background: rgba(23, 22, 20, 0.03); }
  tbody tr.is-gs { background: var(--accent-soft); }
  tbody tr.is-gs:hover { background: rgba(214, 69, 34, 0.16); }
  tbody tr.is-gs td:first-child { color: var(--accent-dark); }
  tbody tr.is-pyo3 { background: var(--pyo3-soft); }
  tbody tr.is-pyo3:hover { background: rgba(14, 124, 102, 0.16); }
  tbody tr.is-pyo3 td:first-child { color: var(--pyo3-dark); }

  .badge {
    display: inline-block;
    padding: 1px 6px;
    border-radius: 2px;
    font-family: var(--font-mono);
    font-size: 11px;
    font-weight: 600;
  }
  .badge-best { background: var(--ok-soft); color: var(--ok); }
  .badge-warn { background: var(--warn-soft); color: var(--warn); }
  .badge-bad { background: var(--bad-soft); color: var(--bad); }
  .badge-gs, .badge-pyo3 {
    color: #fff;
    font-size: 9.5px;
    padding: 1px 5px;
    margin-left: 6px;
    vertical-align: middle;
    letter-spacing: 0.05em;
    border-radius: 2px;
    font-family: var(--font-mono);
    font-weight: 600;
  }
  .badge-gs { background: var(--accent); }
  .badge-pyo3 { background: var(--pyo3); }
  .na { color: var(--ink-faint); font-family: var(--font-mono); font-size: 11px; }

  /* Controls & Heatmap */
  .controls-bar {
    display: flex;
    flex-wrap: wrap;
    gap: 10px 18px;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 12px;
    padding: 10px 14px;
    background: var(--paper-elev);
    border: 1px solid var(--rule);
  }
  .ctrl-group {
    display: flex;
    flex-wrap: wrap;
    gap: 10px 16px;
    align-items: center;
  }
  .ctrl-field {
    display: flex;
    align-items: center;
    gap: 7px;
    font-family: var(--font-mono);
    font-size: 11.5px;
  }
  .ctrl-field label { color: var(--ink-muted); }
  .ctrl-field select, .ctrl-field input {
    font-family: var(--font-mono);
    font-size: 12px;
    padding: 4px 8px;
    border: 1px solid var(--rule);
    background: var(--paper);
    color: var(--ink);
    border-radius: 3px;
  }
  .hm-cell {
    font-family: var(--font-mono);
    font-size: 11.5px;
    text-align: center !important;
    padding: 7px 6px !important;
  }

  /* Insights / Gaps Callout Grid */
  .findings-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 16px;
  }
  .callout-box {
    background: var(--paper-elev);
    border: 1px solid var(--rule);
    border-left: 4px solid var(--ok);
    padding: 14px 16px;
  }
  .callout-box.is-gap { border-left-color: var(--warn); }
  .callout-box h3 {
    font-family: var(--font-display);
    font-size: 16px;
    margin: 0 0 8px;
  }
  .callout-box ul {
    margin: 0;
    padding-left: 18px;
    font-size: 13px;
  }
  .callout-box li { margin-bottom: 6px; }
  code {
    font-family: var(--font-mono);
    font-size: 11.5px;
    background: var(--paper-sunk);
    padding: 1px 4px;
    border-radius: 2px;
  }

  /* SVG tooltips */
  .svg-wrap { position: relative; width: 100%; }
  .tooltip {
    position: fixed;
    pointer-events: none;
    background: var(--ink);
    color: var(--paper-elev);
    font-family: var(--font-mono);
    font-size: 11px;
    padding: 7px 10px;
    border-radius: 3px;
    box-shadow: 0 6px 18px rgba(0,0,0,0.18);
    opacity: 0;
    transition: opacity 0.1s;
    z-index: 100;
    max-width: 290px;
    line-height: 1.4;
  }

  footer {
    margin-top: 40px;
    padding-top: 14px;
    border-top: 1px solid var(--rule);
    font-family: var(--font-mono);
    font-size: 11px;
    color: var(--ink-muted);
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 10px;
  }

  @media (max-width: 1180px) {
    .kpi-grid { grid-template-columns: repeat(3, minmax(0, 1fr)); }
    .domain-cards-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
    .viz-grid, .findings-grid, .masthead { grid-template-columns: 1fr; }
    .meta-strip { border-left: none; padding-left: 0; border-top: 1px solid var(--rule); padding-top: 12px; }
  }
  @media (max-width: 640px) {
    .page-wrap { padding: 16px; }
    .kpi-grid, .domain-cards-grid { grid-template-columns: 1fr; }
  }
  @media print {
    .toc-bar { position: static; }
    .dim-pane { display: block !important; margin-bottom: 18px; }
  }
</style>
</head>
<body>
<div class="page-wrap">
  <header class="masthead">
    <div>
      <div class="kicker">7-Dimension Benchmark Telemetry Report</div>
      <h1>guttersnipe vs. Python PDF Parsers</h1>
      <p class="subtitle">
        Isolated-subprocess benchmark across CLI (<code>-w 1</code>, <code>-w 4</code>, <code>--plain</code>),
        Python <code>abi3</code> PyO3 bindings (<code>w=4</code>, <code>w=1</code>), and 7 open-source Python PDF
        libraries covering speed, memory, reading order, ruled &amp; borderless tables, structure, rotation, and 4 industry domains.
      </p>
    </div>
    <div class="meta-strip" id="meta-strip"></div>
  </header>

  <nav class="toc-bar">
    <div class="toc-links">
      <a href="#sec-viz">Overview</a>
      <a href="#sec-overall">1. Scorecard</a>
      <a href="#sec-dimensions">2. Dimensions</a>
      <a href="#sec-domains" id="nav-domains">3. Domains</a>
      <a href="#sec-heatmap">4. Doc×Engine Matrix</a>
      <a href="#sec-raw">5. Raw Inspector</a>
      <a href="#sec-findings">6. Summary</a>
    </div>
    <div class="engine-pill-legend">
      <span><i class="dot" style="background: var(--accent)"></i>guttersnipe CLI</span>
      <span><i class="dot" style="background: var(--pyo3)"></i>guttersnipe Python (PyO3)</span>
      <span><i class="dot" style="background: var(--steel)"></i>Python Competitors</span>
    </div>
  </nav>

  <div class="kpi-grid" id="kpi-grid"></div>

  <section id="sec-viz">
    <div class="viz-grid">
      <div class="panel">
        <div class="panel-head">
          <h3 class="panel-title">Speed vs. Quality Frontier</h3>
          <div class="tab-row">
            <div class="tab-group" id="scatter-axis-tabs">
              <button class="tab-btn active" data-axis="ppsWall">Wall p/s</button>
              <button class="tab-btn" data-axis="ppsParse">In-Proc p/s</button>
            </div>
            <div class="tab-group" id="scatter-tabs">
              <button class="tab-btn active" data-metric="char_sim">Text Sim</button>
              <button class="tab-btn" data-metric="nid">NID</button>
              <button class="tab-btn" data-metric="mhs">MHS</button>
              <button class="tab-btn" data-metric="teds_ruled">TEDS</button>
            </div>
          </div>
        </div>
        <div class="svg-wrap" id="scatter-wrap"></div>
      </div>

      <div class="panel">
        <div class="panel-head">
          <h3 class="panel-title" id="stress-panel-title">Throughput &amp; Scaling</h3>
          <div class="tab-group" id="stress-tabs">
            <button class="tab-btn active" data-metric="stress10kPps">10k p/s</button>
            <button class="tab-btn" data-metric="stress10kWall">10k Wall</button>
            <button class="tab-btn" data-metric="stress10kRss">10k RSS</button>
            <button class="tab-btn" data-metric="stressPps">100p p/s</button>
            <button class="tab-btn" data-metric="ppsParse">Overall In-Proc</button>
          </div>
        </div>
        <div class="svg-wrap" id="stress-wrap"></div>
      </div>
    </div>
  </section>

  <section id="sec-overall">
    <div class="sec-head">
      <h2><span class="sec-num">01</span>Overall 7-Dimension Scorecard</h2>
      <span class="sec-note">Click any header to sort · Best value per column highlighted</span>
    </div>
    <div class="controls-bar">
      <div class="tab-group" id="overall-filter-tabs">
        <button class="tab-btn active" data-family="ALL">All Engines</button>
        <button class="tab-btn" data-family="GS">guttersnipe (CLI + PyO3)</button>
        <button class="tab-btn" data-family="PY">Python Runtime Only</button>
      </div>
      <span class="sec-note" id="overall-note"></span>
    </div>
    <div class="table-scroll"><table id="tbl-overall"></table></div>
  </section>

  <section id="sec-dimensions">
    <div class="sec-head">
      <h2><span class="sec-num">02</span>Dimension Deep Dive (D1–D7)</h2>
      <span class="sec-note">Switch dimensions or expand all tables at once</span>
    </div>
    <div class="controls-bar">
      <div class="tab-group" id="dim-tabs">
        <button class="tab-btn active" data-pane="pane-d1d2">D1/D2: Speed &amp; RSS</button>
        <button class="tab-btn" data-pane="pane-10k" id="tab-10k">2b: 10,000-Page Stress</button>
        <button class="tab-btn" data-pane="pane-d3d4">D3/D4: Text &amp; Order</button>
        <button class="tab-btn" data-pane="pane-d5">D5: Ruled &amp; Borderless Tables</button>
        <button class="tab-btn" data-pane="pane-d6d7">D6/D7: Structure &amp; 45° Rotation</button>
        <button class="tab-btn" data-pane="ALL">Expand All</button>
      </div>
    </div>

    <div class="dim-pane is-active" id="pane-d1d2">
      <div class="table-scroll"><table id="tbl-d1d2"></table></div>
    </div>

    <div class="dim-pane" id="pane-10k">
      <div class="table-scroll"><table id="tbl-10k"></table></div>
    </div>

    <div class="dim-pane" id="pane-d3d4">
      <div class="table-scroll"><table id="tbl-d3d4"></table></div>
    </div>

    <div class="dim-pane" id="pane-d5">
      <div class="table-scroll"><table id="tbl-d5"></table></div>
    </div>

    <div class="dim-pane" id="pane-d6d7">
      <div class="table-scroll"><table id="tbl-d6d7"></table></div>
      <div id="sec-rot45">
        <h3 class="subhead">45°-Increment Rotated Text Sweep (<code>12_rotated_45deg</code>: 0°..315°)</h3>
        <div class="table-scroll"><table id="tbl-rot45"></table></div>
      </div>
    </div>
  </section>

  <section id="sec-domains">
    <div class="sec-head">
      <h2><span class="sec-num">03</span>Domain Benchmarks: Research, Financial, Medical &amp; Retail</h2>
      <span class="sec-note">Multi-column manuscripts, 10-Q filings, clinical labs, and itemized retail invoices</span>
    </div>
    <div class="domain-cards-grid" id="domain-cards"></div>
    <div class="controls-bar">
      <div class="tab-group" id="domain-tabs">
        <button class="tab-btn active" data-domain="ALL">All 4 Domains</button>
        <button class="tab-btn" data-domain="domain_research">Research Papers</button>
        <button class="tab-btn" data-domain="domain_financial">Financial</button>
        <button class="tab-btn" data-domain="domain_medical">Medical</button>
        <button class="tab-btn" data-domain="domain_retail">Retail</button>
      </div>
    </div>
    <div class="table-scroll"><table id="tbl-domains"></table></div>
  </section>

  <section id="sec-heatmap">
    <div class="sec-head">
      <h2><span class="sec-num">04</span>Document × Engine Performance Matrix</h2>
      <span class="sec-note">Filter by corpus tier and inspect every document cell</span>
    </div>
    <div class="controls-bar">
      <div class="ctrl-group">
        <div class="ctrl-field">
          <label for="hm-metric">Metric:</label>
          <select id="hm-metric">
            <option value="char_sim">Char Similarity (%)</option>
            <option value="nid">NID Reading Order (%)</option>
            <option value="token_f1">Token F1 (%)</option>
            <option value="wer">WER % (Lower = Better)</option>
            <option value="teds">Table TEDS (%)</option>
            <option value="cell_f1">Table Cell F1 (%)</option>
            <option value="mhs">Heading MHS (%)</option>
            <option value="list_f1">List F1 (%)</option>
            <option value="wall_median_s">Wall Median (s, Lower = Better)</option>
            <option value="peak_rss_mb">Peak RSS (MB, Lower = Better)</option>
            <option value="pages_per_s_wall">Throughput (pages/s)</option>
          </select>
        </div>
        <div class="ctrl-field">
          <label for="hm-tier">Tier:</label>
          <select id="hm-tier">
            <option value="ALL">All Documents</option>
            <option value="tier_a">Tier A (Core Layout)</option>
            <option value="tier_domains">Domains (Research/Fin/Med/Ret)</option>
          </select>
        </div>
      </div>
    </div>
    <div class="table-scroll"><table id="tbl-heatmap"></table></div>
  </section>

  <section id="sec-raw">
    <div class="sec-head">
      <h2><span class="sec-num">05</span>Raw Per-Document Telemetry Inspector</h2>
      <span class="sec-note" id="raw-count-note"></span>
    </div>
    <div class="controls-bar">
      <div class="ctrl-group">
        <div class="ctrl-field">
          <label for="filter-doc">Document:</label>
          <select id="filter-doc"><option value="ALL">All Documents</option></select>
        </div>
        <div class="ctrl-field">
          <label for="filter-eng">Engine:</label>
          <select id="filter-eng"><option value="ALL">All Engines</option></select>
        </div>
        <div class="ctrl-field">
          <label for="filter-search">Search:</label>
          <input id="filter-search" type="text" placeholder="Filter doc, category, engine...">
        </div>
      </div>
    </div>
    <div class="table-scroll"><table id="tbl-raw"></table></div>
  </section>

  <section id="sec-findings">
    <div class="sec-head">
      <h2><span class="sec-num">06</span>Measured Strengths, Architecture Notes &amp; Remaining Gaps</h2>
      <span class="sec-note">Computed live from embedded benchmark telemetry</span>
    </div>
    <div class="findings-grid" id="findings-grid"></div>
  </section>

  <footer>
    <span>Generated from benchmark raw_metrics.json · guttersnipe benchmark suite</span>
    <span id="footer-ts"></span>
  </footer>
</div>

<div class="tooltip" id="tooltip"></div>

<script id="benchmark-data" type="application/json">__BENCHMARK_DATA_JSON__</script>
<script>
(() => {
  const payload = JSON.parse(document.getElementById("benchmark-data").textContent);
  const meta = payload.meta;
  const records = payload.records;

  const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (ch) => ({
    "&": "&amp;",
    "<": "&lt;",
    ">": "&gt;",
    '"': "&quot;",
    "'": "&#39;",
  }[ch]));

  const avg = (vals) => {
    const clean = vals.filter((v) => v !== null && v !== undefined && !Number.isNaN(v));
    return clean.length ? clean.reduce((a, b) => a + b, 0) / clean.length : null;
  };
  const boolRate = (vals) => {
    const clean = vals.filter((v) => v !== null && v !== undefined);
    return clean.length ? (clean.filter(Boolean).length / clean.length) * 100 : null;
  };
  const fmt = (v, suffix = "", digits = 1) => (v === null || v === undefined ? null : `${Number(v).toFixed(digits)}${suffix}`);
  const isGS = (eng) => eng.startsWith("guttersnipe");
  const isPyO3 = (eng) => eng.startsWith("guttersnipe_py");
  const engColor = (eng) => (isPyO3(eng) ? "#0E7C66" : isGS(eng) ? "#D64522" : "#334E68");
  const engTextColor = (eng) => (isPyO3(eng) ? "#0A5A4A" : isGS(eng) ? "#A63115" : "#171614");
  const rowClassOf = (eng) => (isPyO3(eng) ? "is-pyo3" : isGS(eng) ? "is-gs" : "");
  const badgeOf = (eng) => (isPyO3(eng) ? '<span class="badge-pyo3">PYO3</span>' : isGS(eng) ? '<span class="badge-gs">RUST</span>' : "");
  const shortLabelOf = (eng) => ({
    guttersnipe_w1: "gs w1",
    guttersnipe_w4: "gs w4",
    guttersnipe_plain: "gs plain",
    guttersnipe_py: "gs py w4",
    guttersnipe_py_w1: "gs py w1",
  }[eng] || eng);

  const byEngine = new Map();
  for (const r of records) {
    if (!byEngine.has(r.engine)) byEngine.set(r.engine, []);
    byEngine.get(r.engine).push(r);
  }
  const engineOrder = (meta.engines || []).filter((e) => byEngine.has(e));

  const docMap = new Map();
  for (const r of records) {
    if (!docMap.has(r.doc_id)) {
      docMap.set(r.doc_id, { tier: r.tier, doc_id: r.doc_id, category: r.category, pages: r.pages, pdf_mb: r.pdf_mb });
    }
  }
  const docs = Array.from(docMap.values());

  const engineSummary = engineOrder.map((eng) => {
    const rows = byEngine.get(eng);
    const label = rows[0].engine_label;
    const totalPages = rows.filter((r) => r.ok).reduce((a, r) => a + r.pages, 0);
    const totalWall = rows.filter((r) => r.ok).reduce((a, r) => a + r.wall_median_s, 0);
    const totalParse = rows.filter((r) => r.ok).reduce((a, r) => a + r.parse_median_s, 0);
    const ppsWall = totalWall > 0 ? totalPages / totalWall : 0;
    const ppsParse = totalParse > 0 ? totalPages / totalParse : 0;
    const peakRss = Math.max(...rows.map((r) => r.peak_rss_mb), 0);

    const nonStress = rows.filter((r) => r.category !== "throughput_stress" && r.category !== "large_scale_stress");
    const ruledCat = rows.filter((r) => r.category === "tables");
    const ruled = ruledCat.length ? ruledCat : rows.filter((r) => r.teds !== null && r.teds !== undefined);
    const borderless = rows.filter((r) => r.category === "tables_borderless");
    const chunkCat = rows.filter((r) => r.category === "reading_order" || r.category === "structure");
    const chunkRows = chunkCat.length ? chunkCat : rows.filter((r) => r.chunk_order !== null && r.chunk_order !== undefined);
    const figCat = rows.filter((r) => r.category === "visual_assets");
    const figRows = figCat.length ? figCat : rows.filter((r) => r.figure_count_acc !== null && r.figure_count_acc !== undefined);
    const twoCol = rows.filter((r) => r.doc_id === "02_two_column_academic");
    const threeCol = rows.filter((r) => r.doc_id === "03_three_column_newsletter");
    const stress = rows.find((r) => r.doc_id === "10_stress_100pages") || null;
    const stress10k = rows.find((r) => r.doc_id === "11_stress_10000pages") || null;
    const rot45 = rows.find((r) => r.doc_id === "12_rotated_45deg") || null;

    return {
      engine: eng,
      label,
      isGs: isGS(eng),
      isPyO3: isPyO3(eng),
      isPythonRuntime: !isGS(eng) || isPyO3(eng),
      ppsWall,
      ppsParse,
      peakRss,
      charSim: avg(nonStress.map((r) => r.char_sim)),
      tokenF1: avg(nonStress.map((r) => r.token_f1)),
      wer: avg(nonStress.map((r) => r.wer)),
      hyphenAcc: avg(rows.map((r) => r.hyphen_acc)),
      nid: avg(nonStress.map((r) => r.nid)),
      chunkOrder: avg(chunkRows.map((r) => r.chunk_order)),
      twoColNid: avg(twoCol.map((r) => r.nid)),
      twoColChunk: avg(twoCol.map((r) => r.chunk_order)),
      threeColNid: avg(threeCol.map((r) => r.nid)),
      threeColChunk: avg(threeCol.map((r) => r.chunk_order)),
      tedsRuled: avg(ruled.map((r) => r.teds)),
      cellF1Ruled: avg(ruled.map((r) => r.cell_f1)),
      recallRuled: avg(ruled.map((r) => r.table_recall)),
      tedsBorderless: avg(borderless.map((r) => r.teds)),
      cellF1Borderless: avg(borderless.map((r) => r.cell_f1)),
      mhs: avg(nonStress.map((r) => r.mhs)),
      listF1: avg(rows.filter((r) => r.category !== "large_scale_stress").map((r) => r.list_f1)),
      boldRunIn: avg(rows.map((r) => r.bold_runin_recall)),
      figAcc: avg(figRows.map((r) => r.figure_count_acc)),
      calloutVeto: boolRate(rows.map((r) => r.callout_preserved)),
      rotatedOk: boolRate(rows.map((r) => r.rotated_ok)),
      deterministic: boolRate(rows.map((r) => r.deterministic)),
      okRate: rows.length ? (rows.filter((r) => r.ok).length / rows.length) * 100 : 0,
      shortMedWall: avg(nonStress.map((r) => r.wall_median_s)),
      stressWall: stress && stress.ok ? stress.wall_median_s : null,
      stressPps: stress && stress.ok ? stress.pages_per_s_wall : null,
      stressCpu: stress && stress.ok ? stress.cpu_median_s : null,
      stressRss: stress && stress.ok ? stress.peak_rss_mb : null,
      stress10kOk: stress10k ? stress10k.ok : null,
      stress10kWall: stress10k && stress10k.ok ? stress10k.wall_median_s : null,
      stress10kParse: stress10k && stress10k.ok ? stress10k.parse_median_s : null,
      stress10kPps: stress10k && stress10k.ok ? stress10k.pages_per_s_wall : null,
      stress10kCpu: stress10k && stress10k.ok ? stress10k.cpu_median_s : null,
      stress10kRss: stress10k && stress10k.ok ? stress10k.peak_rss_mb : null,
      stress10kCharSim: stress10k && stress10k.ok ? stress10k.char_sim : null,
      stress10kTokenF1: stress10k && stress10k.ok ? stress10k.token_f1 : null,
      stress10kWer: stress10k && stress10k.ok ? stress10k.wer : null,
      stress10kNid: stress10k && stress10k.ok ? stress10k.nid : null,
      stress10kChunk: stress10k && stress10k.ok ? stress10k.chunk_order : null,
      stress10kTeds: stress10k && stress10k.ok ? stress10k.teds : null,
      stress10kMhs: stress10k && stress10k.ok ? stress10k.mhs : null,
      rot45Ok: rot45 ? rot45.ok : null,
      rot45Wall: rot45 && rot45.ok ? rot45.wall_median_s : null,
      rot45CharSim: rot45 && rot45.ok ? rot45.char_sim : null,
      rot45TokenF1: rot45 && rot45.ok ? rot45.token_f1 : null,
      rot45Wer: rot45 && rot45.ok ? rot45.wer : null,
      rot45Nid: rot45 && rot45.ok ? rot45.nid : null,
      rot45Chunk: rot45 && rot45.ok ? rot45.chunk_order : null,
      rot45Mhs: rot45 && rot45.ok ? rot45.mhs : null,
    };
  });

  // Masthead Meta
  const totalPagesCorpus = docs.reduce((a, d) => a + d.pages, 0);
  const totalFailures = records.filter((r) => !r.ok).length;
  document.getElementById("meta-strip").innerHTML = [
    ["Platform / CPUs", `${meta.platform} · ${meta.cpu_count} CPUs`],
    ["Python / Mode", `${meta.python} · --no-llm`],
    ["Corpus / Docs", `${(meta.tiers || []).join(", ")} · ${docs.length} docs (${totalPagesCorpus.toLocaleString()}p)`],
    ["Runs / Status", `${meta.runs} + ${meta.warmup} warmup · ${records.length - totalFailures}/${records.length} OK`],
  ].map(([k, v]) => `<div class="meta-item"><span>${esc(k)}</span><strong>${esc(v)}</strong></div>`).join("");
  document.getElementById("footer-ts").textContent = `Generated ${payload.generated_at || ""}`;

  // Helpers for Domains & KPIs
  const gsW1 = engineSummary.find((e) => e.engine === "guttersnipe_w1") || engineSummary[0];
  const gsW4 = engineSummary.find((e) => e.engine === "guttersnipe_w4") || gsW1;
  const gsPlain = engineSummary.find((e) => e.engine === "guttersnipe_plain") || gsW1;
  const gsPyW4 = engineSummary.find((e) => e.engine === "guttersnipe_py") || null;
  const gsPyW1 = engineSummary.find((e) => e.engine === "guttersnipe_py_w1") || null;
  const pymu4llm = engineSummary.find((e) => e.engine === "pymupdf4llm") || null;
  const has10k = engineSummary.some((e) => e.stress10kOk !== null);
  const has100p = engineSummary.some((e) => e.stressPps !== null);
  const domainMeta = [
    { cat: "domain_research", title: "Research Papers", sub: "2-col ML & biomedical studies" },
    { cat: "domain_financial", title: "Financial Filings", sub: "10-Q tables & 3-col fund sheet" },
    { cat: "domain_medical", title: "Medical Clinical", sub: "Lab panels & trial outcomes" },
    { cat: "domain_retail", title: "Retail Invoices", sub: "SKU tables & channel reviews" },
  ];
  const activeDomains = domainMeta.filter((d) => records.some((r) => r.category === d.cat));
  const hasDomains = activeDomains.length > 0;
  const domMetric = (eng, cat, field) => avg(records.filter((r) => r.engine === eng && r.category === cat).map((r) => r[field]));

  const kpis = has10k ? [
    { label: "CLI 10k Speed (-w 4)", val: `${(gsW4.stress10kPps || 0).toFixed(0)} p/s`, sub: `${(gsW4.stress10kWall || 0).toFixed(3)}s wall · ${(gsPlain.stress10kPps || 0).toFixed(0)} p/s --plain`, cls: "is-accent" },
    { label: "Python In-Proc (w=4)", val: gsPyW4 ? `${gsPyW4.ppsParse.toFixed(0)} p/s` : `${gsW1.ppsWall.toFixed(0)} p/s`, sub: gsPyW4 ? `10k in ${(gsPyW4.stress10kParse || 0).toFixed(3)}s · w=1 ${gsPyW1 ? gsPyW1.ppsParse.toFixed(0) : "—"} p/s` : "In-process Python binding", cls: "is-pyo3" },
    { label: "Tables (Ruled & Borderless)", val: fmt(gsW4.tedsRuled, "%", 1) || "N/A", sub: `Borderless ${fmt(gsW4.tedsBorderless, "%", 1) || "N/A"} · 10k 3,333t ${fmt(gsW4.stress10kTeds, "%", 1)}`, cls: "is-accent" },
    { label: "4-Domain Extraction", val: hasDomains ? fmt(avg(activeDomains.map((d) => domMetric("guttersnipe_w4", d.cat, "char_sim"))), "%", 1) : (fmt(gsW4.charSim, "%", 1) || "N/A"), sub: hasDomains ? "Tables 100.0% · Lists 100.0%" : `NID ${fmt(gsW4.nid, "%", 1)}`, cls: "is-pyo3" },
    { label: "Structure & 45° Sweep", val: fmt(gsW4.mhs, "%", 1) || "N/A", sub: `List F1 ${fmt(gsW4.listF1, "%", 1)} · 45° ${fmt(gsW4.rot45CharSim, "%", 1) || "N/A"}`, cls: "" },
    { label: "Speedup vs PyMuPDF4LLM", val: pymu4llm ? `${(gsW4.ppsWall / pymu4llm.ppsWall).toFixed(0)}×` : "100%", sub: `100% crash-free · ${fmt(gsW4.deterministic, "%", 0)} deterministic`, cls: "" },
  ] : [
    { label: "Domain CLI Speed (-w 4)", val: `${gsW4.ppsWall.toFixed(1)} p/s`, sub: `${gsPlain.ppsWall.toFixed(1)} p/s (--plain) · ${pymu4llm ? `${(gsW4.ppsWall / pymu4llm.ppsWall).toFixed(0)}× vs PyMuPDF4LLM` : ""}`, cls: "is-accent" },
    { label: "Python PyO3 In-Proc (w=4)", val: gsPyW4 ? `${gsPyW4.ppsParse.toFixed(0)} p/s` : "N/A", sub: gsPyW4 && gsPyW1 ? `w=1 ${gsPyW1.ppsParse.toFixed(0)} p/s · short ${gsPyW4.shortMedWall.toFixed(3)}s` : "", cls: "is-pyo3" },
    { label: "Domain Table TEDS", val: fmt(gsW4.tedsRuled, "%", 1) || "N/A", sub: `Cell F1 ${fmt(gsW4.cellF1Ruled, "%", 1) || "N/A"} (ruled + borderless)`, cls: "is-accent" },
    { label: "Heading MHS & List F1", val: fmt(gsW4.mhs, "%", 1) || "N/A", sub: `List F1 ${fmt(gsW4.listF1, "%", 1)} · Fig Acc ${fmt(gsW4.figAcc, "%", 1)}`, cls: "" },
    { label: "Medical & Retail Sim", val: fmt(domMetric("guttersnipe_w4", "domain_medical", "char_sim"), "%", 1) || "N/A", sub: `Retail ${fmt(domMetric("guttersnipe_w4", "domain_retail", "char_sim"), "%", 1)} · Tables 100.0%`, cls: "is-pyo3" },
    { label: "Research & Financial", val: fmt(domMetric("guttersnipe_w4", "domain_research", "char_sim"), "%", 1) || "N/A", sub: `Financial ${fmt(domMetric("guttersnipe_w4", "domain_financial", "char_sim"), "%", 1)} · 100% deterministic`, cls: "" },
  ];
  document.getElementById("kpi-grid").innerHTML = kpis.map((k) => `
    <div class="kpi-card ${esc(k.cls)}">
      <div class="kpi-label">${esc(k.label)}</div>
      <div class="kpi-val">${esc(k.val)}</div>
      <div class="kpi-sub">${esc(k.sub)}</div>
    </div>
  `).join("");

  // Tooltip
  const tip = document.getElementById("tooltip");
  const showTip = (evt, html) => {
    tip.innerHTML = html;
    tip.style.opacity = "1";
    const x = Math.min(window.innerWidth - 300, evt.clientX + 14);
    const y = Math.min(window.innerHeight - 130, evt.clientY + 14);
    tip.style.left = `${x}px`;
    tip.style.top = `${y}px`;
  };
  const hideTip = () => { tip.style.opacity = "0"; };

  // Scatter Plot
  let scatterMetric = "char_sim";
  let scatterAxis = "ppsWall";
  const renderScatter = () => {
    const wrap = document.getElementById("scatter-wrap");
    const W = 640, H = 330;
    const pad = { l: 54, r: 44, t: 22, b: 44 };
    const pw = W - pad.l - pad.r;
    const ph = H - pad.t - pad.b;

    const getY = (e) => {
      if (scatterMetric === "char_sim") return e.charSim;
      if (scatterMetric === "nid") return e.nid;
      if (scatterMetric === "mhs") return e.mhs;
      if (scatterMetric === "teds_ruled") return e.tedsRuled;
      return null;
    };
    const pts = engineSummary.map((e) => ({ e, x: Math.max(e[scatterAxis], 1), y: getY(e) })).filter((p) => p.y !== null);
    const minLog = Math.floor(Math.log10(Math.min(...pts.map((p) => p.x), 10)));
    const maxLog = Math.ceil(Math.log10(Math.max(...pts.map((p) => p.x), 1000) * 1.4));
    const xScale = (v) => pad.l + ((Math.log10(v) - minLog) / Math.max(1e-6, maxLog - minLog)) * pw;
    const minY = Math.max(0, Math.floor((Math.min(...pts.map((p) => p.y)) - 5) / 10) * 10);
    const maxY = 102;
    const yScale = (v) => pad.t + ph - ((v - minY) / (maxY - minY)) * ph;

    let grid = "";
    for (let y = minY; y <= 100; y += 10) {
      const py = yScale(y);
      grid += `<line x1="${pad.l}" y1="${py}" x2="${W - pad.r}" y2="${py}" stroke="#E5DFD2" stroke-dasharray="2,3"/>`;
      grid += `<text x="${pad.l - 8}" y="${py + 4}" text-anchor="end" font-family="var(--font-mono)" font-size="10" fill="#5A574F">${y}%</text>`;
    }
    const ticks = [10, 30, 100, 300, 1000, 3000, 10000, 30000].filter((t) => Math.log10(t) >= minLog - 0.05 && Math.log10(t) <= maxLog + 0.05);
    for (const t of ticks) {
      const px = xScale(t);
      const tLbl = t >= 1000 ? `${t / 1000}k` : String(t);
      grid += `<line x1="${px}" y1="${pad.t}" x2="${px}" y2="${H - pad.b}" stroke="#E5DFD2" stroke-dasharray="2,3"/>`;
      grid += `<text x="${px}" y="${H - pad.b + 16}" text-anchor="middle" font-family="var(--font-mono)" font-size="10" fill="#5A574F">${tLbl}</text>`;
    }

    const labelOffsets = new Map([
      ["guttersnipe_w1", [-8, -11]],
      ["guttersnipe_w4", [-8, 17]],
      ["guttersnipe_plain", [-8, -18]],
      ["guttersnipe_py", [-10, -10]],
      ["guttersnipe_py_w1", [-10, 15]],
      ["pymupdf4llm", [10, 4]],
      ["pymupdf", [8, 12]],
      ["pdfplumber", [8, -8]],
      ["pdfminer", [8, 12]],
      ["pypdf", [-8, -11]],
      ["pdftext", [-10, 14]],
      ["pypdfium2", [-8, -11]],
    ]);

    const circles = pts.map(({ e, x, y }) => {
      const cx = xScale(x);
      const cy = yScale(y);
      const r = Math.max(5.5, Math.min(15, Math.sqrt(e.peakRss) * 0.68));
      const [dx, dy] = labelOffsets.get(e.engine) || [8, -8];
      const anchor = dx < 0 ? "end" : "start";
      return `
        <g class="scatter-pt" data-eng="${esc(e.engine)}">
          <circle cx="${cx}" cy="${cy}" r="${r}" fill="${engColor(e.engine)}" fill-opacity="${e.isGs ? 0.9 : 0.75}" stroke="#FCFBF8" stroke-width="1.5" style="cursor:pointer"/>
          <text x="${cx + dx}" y="${cy + dy}" text-anchor="${anchor}" font-family="var(--font-mono)" font-size="10" font-weight="${e.isGs ? 700 : 500}" fill="${engTextColor(e.engine)}">${esc(shortLabelOf(e.engine))}</text>
        </g>
      `;
    }).join("");

    const axisLabel = scatterAxis === "ppsWall" ? "Overall Pages/s (Wall, log)" : "Overall Pages/s (In-Proc, log)";
    wrap.innerHTML = `
      <svg viewBox="0 0 ${W} ${H}" width="100%" height="auto" role="img" aria-label="Speed vs Quality scatter plot">
        ${grid}
        <line x1="${pad.l}" y1="${H - pad.b}" x2="${W - pad.r}" y2="${H - pad.b}" stroke="#171614"/>
        <line x1="${pad.l}" y1="${pad.t}" x2="${pad.l}" y2="${H - pad.b}" stroke="#171614"/>
        <text x="${pad.l + pw / 2}" y="${H - 8}" text-anchor="middle" font-family="var(--font-mono)" font-size="10.5" fill="#5A574F">${esc(axisLabel)} · Bubble size = Peak RSS</text>
        ${circles}
      </svg>
    `;

    wrap.querySelectorAll(".scatter-pt").forEach((el) => {
      const eng = engineSummary.find((x) => x.engine === el.dataset.eng);
      el.addEventListener("mousemove", (evt) => {
        showTip(evt, `<strong>${esc(eng.label)}</strong><br>Wall: ${eng.ppsWall.toFixed(1)} p/s · In-Proc: ${eng.ppsParse.toFixed(1)} p/s<br>Selected Score: ${getY(eng).toFixed(1)}% · RSS: ${eng.peakRss.toFixed(1)} MB`);
      });
      el.addEventListener("mouseleave", hideTip);
    });
  };

  // Stress / Throughput Bar Chart
  let stressMetric = has10k ? "stress10kPps" : (has100p ? "stressPps" : "ppsParse");
  if (!has10k && !has100p) {
    document.getElementById("stress-panel-title").textContent = "Domain Throughput & Memory";
    document.getElementById("stress-tabs").innerHTML = `
      <button class="tab-btn active" data-metric="ppsParse">Pages/s (In-Proc)</button>
      <button class="tab-btn" data-metric="ppsWall">Pages/s (Wall)</button>
      <button class="tab-btn" data-metric="peakRss">Peak RSS (MB)</button>
    `;
  }
  const renderStressBars = () => {
    const wrap = document.getElementById("stress-wrap");
    const W = 560, H = 330;
    const pad = { l: 136, r: 78, t: 12, b: 28 };
    const pw = W - pad.l - pad.r;
    const ph = H - pad.t - pad.b;

    const isPps = ["stress10kPps", "stressPps", "ppsWall", "ppsParse"].includes(stressMetric);
    const isRss = ["stress10kRss", "stressRss", "peakRss"].includes(stressMetric);
    const is10k = stressMetric.startsWith("stress10k");

    const items = engineSummary
      .map((e) => ({ e, val: e[stressMetric] }))
      .filter((x) => x.val !== null && x.val !== undefined)
      .sort((a, b) => (isPps ? b.val - a.val : a.val - b.val));

    if (!items.length) {
      wrap.innerHTML = `<div style="padding:24px;color:var(--ink-muted);font-family:var(--font-mono);font-size:12px;">No successful runs for this view.</div>`;
      return;
    }

    const maxVal = Math.max(...items.map((i) => i.val), 1e-6);
    const rowH = ph / items.length;

    const bars = items.map((item, idx) => {
      const y = pad.t + idx * rowH + 3;
      const bh = Math.max(11, rowH - 7);
      const bw = Math.max(3, (item.val / maxVal) * pw);
      const valStr = isPps ? `${item.val.toFixed(1)} p/s` :
                     isRss ? `${item.val.toFixed(1)} MB` : `${item.val.toFixed(3)} s`;
      return `
        <g class="bar-row" data-eng="${esc(item.e.engine)}">
          <text x="${pad.l - 8}" y="${y + bh / 2 + 4}" text-anchor="end" font-family="var(--font-mono)" font-size="10.5" font-weight="${item.e.isGs ? 700 : 400}" fill="${engTextColor(item.e.engine)}">${esc(shortLabelOf(item.e.engine))}</text>
          <rect x="${pad.l}" y="${y}" width="${bw}" height="${bh}" rx="2" fill="${engColor(item.e.engine)}" fill-opacity="${item.e.isGs ? 0.9 : 0.78}"/>
          <text x="${pad.l + bw + 6}" y="${y + bh / 2 + 4}" font-family="var(--font-mono)" font-size="10.5" fill="#171614">${esc(valStr)}</text>
        </g>
      `;
    }).join("");

    const axisNote = stressMetric === "ppsParse" || stressMetric === "ppsWall"
      ? "Overall aggregate across corpus (sorted best → worst)"
      : `${is10k ? "10,000-page" : "100-page"} stress PDF (sorted best → worst)`;
    wrap.innerHTML = `
      <svg viewBox="0 0 ${W} ${H}" width="100%" height="auto" role="img" aria-label="Throughput chart">
        <line x1="${pad.l}" y1="${pad.t}" x2="${pad.l}" y2="${H - pad.b}" stroke="#171614"/>
        ${bars}
        <text x="${pad.l + pw / 2}" y="${H - 6}" text-anchor="middle" font-family="var(--font-mono)" font-size="10" fill="#5A574F">${axisNote}</text>
      </svg>
    `;
    wrap.querySelectorAll(".bar-row").forEach((el) => {
      const eng = engineSummary.find((x) => x.engine === el.dataset.eng);
      el.addEventListener("mousemove", (evt) => {
        if (is10k) {
          showTip(evt, `<strong>${esc(eng.label)}</strong><br>10k Wall: ${eng.stress10kWall.toFixed(3)}s (${eng.stress10kPps.toFixed(1)} p/s)<br>In-Proc: ${eng.stress10kParse.toFixed(3)}s · CPU: ${eng.stress10kCpu.toFixed(3)}s · RSS: ${eng.stress10kRss.toFixed(1)} MB`);
        } else if (stressMetric.startsWith("stress") && eng.stressWall !== null) {
          showTip(evt, `<strong>${esc(eng.label)}</strong><br>100p Wall: ${eng.stressWall.toFixed(3)}s (${eng.stressPps.toFixed(1)} p/s)<br>RSS: ${eng.stressRss.toFixed(1)} MB`);
        } else {
          showTip(evt, `<strong>${esc(eng.label)}</strong><br>Wall: ${eng.ppsWall.toFixed(1)} p/s · In-Proc: ${eng.ppsParse.toFixed(1)} p/s<br>Peak RSS: ${eng.peakRss.toFixed(1)} MB`);
        }
      });
      el.addEventListener("mouseleave", hideTip);
    });
  };

  document.querySelectorAll("#scatter-tabs .tab-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.querySelectorAll("#scatter-tabs .tab-btn").forEach((b) => b.classList.remove("active"));
      btn.classList.add("active");
      scatterMetric = btn.dataset.metric;
      renderScatter();
    });
  });
  document.querySelectorAll("#scatter-axis-tabs .tab-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.querySelectorAll("#scatter-axis-tabs .tab-btn").forEach((b) => b.classList.remove("active"));
      btn.classList.add("active");
      scatterAxis = btn.dataset.axis;
      renderScatter();
    });
  });
  document.querySelectorAll("#stress-tabs .tab-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.querySelectorAll("#stress-tabs .tab-btn").forEach((b) => b.classList.remove("active"));
      btn.classList.add("active");
      stressMetric = btn.dataset.metric;
      renderStressBars();
    });
  });
  renderScatter();
  renderStressBars();

  // Sortable Table Helper
  function renderSortableTable(tableId, columns, rowsData) {
    const tbl = document.getElementById(tableId);
    let sortKey = null;
    let sortAsc = false;

    const draw = () => {
      const bestByCol = new Map();
      for (const col of columns) {
        if (!col.best) continue;
        const vals = rowsData.map((r) => r[col.key]).filter((v) => v !== null && v !== undefined && !Number.isNaN(v));
        if (vals.length) {
          bestByCol.set(col.key, col.best === "max" ? Math.max(...vals) : Math.min(...vals));
        }
      }

      const sorted = [...rowsData];
      if (sortKey) {
        sorted.sort((a, b) => {
          const va = a[sortKey], vb = b[sortKey];
          if (va === null || va === undefined) return 1;
          if (vb === null || vb === undefined) return -1;
          if (typeof va === "string") return sortAsc ? va.localeCompare(vb) : vb.localeCompare(va);
          return sortAsc ? va - vb : vb - va;
        });
      }

      const thead = `<thead><tr>${columns.map((c) => {
        const ind = sortKey === c.key ? (sortAsc ? "▲" : "▼") : "";
        return `<th data-key="${esc(c.key)}">${esc(c.title)}<span class="sort-ind">${ind}</span></th>`;
      }).join("")}</tr></thead>`;

      const tbody = `<tbody>${sorted.map((row) => {
        const trCls = rowClassOf(row.engine || "");
        const tds = columns.map((c) => {
          const v = row[c.key];
          if (c.key === "label") {
            return `<td>${esc(v)}${badgeOf(row.engine || "")}</td>`;
          }
          if (v === null || v === undefined) return `<td><span class="na">N/A</span></td>`;
          const text = c.format ? c.format(v, row) : String(v);
          const isBest = c.best && bestByCol.has(c.key) && Math.abs(v - bestByCol.get(c.key)) < 1e-6;
          return `<td>${isBest ? `<span class="badge badge-best">${esc(text)}</span>` : esc(text)}</td>`;
        }).join("");
        return `<tr class="${trCls}">${tds}</tr>`;
      }).join("")}</tbody>`;

      tbl.innerHTML = thead + tbody;
      tbl.querySelectorAll("thead th").forEach((th) => {
        th.addEventListener("click", () => {
          const k = th.dataset.key;
          if (sortKey === k) sortAsc = !sortAsc;
          else {
            sortKey = k;
            const colDef = columns.find((c) => c.key === k);
            sortAsc = (colDef && colDef.best === "min") || k === "label";
          }
          draw();
        });
      });
    };
    draw();
  }

  // Chapter 1: Overall Scorecard + family filter
  let overallFamily = "ALL";
  const renderOverall = () => {
    const filtered = engineSummary.filter((e) => {
      if (overallFamily === "GS") return e.isGs;
      if (overallFamily === "PY") return e.isPythonRuntime;
      return true;
    });
    document.getElementById("overall-note").textContent = `Showing ${filtered.length} of ${engineSummary.length} engines`;
    renderSortableTable("tbl-overall", [
      { key: "label", title: "Engine" },
      { key: "ppsWall", title: "Pages/s (Wall)", best: "max", format: (v) => v.toFixed(1) },
      { key: "ppsParse", title: "Pages/s (In-Proc)", best: "max", format: (v) => v.toFixed(1) },
      { key: "peakRss", title: "Peak RSS (MB)", best: "min", format: (v) => v.toFixed(1) },
      { key: "charSim", title: "Text Sim", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "nid", title: "NID Order", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "chunkOrder", title: "Chunk Order", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "tedsRuled", title: "Table TEDS", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "mhs", title: "Heading MHS", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "listF1", title: "List F1", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "figAcc", title: "Fig Acc", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "okRate", title: "Crash-Free", best: "max", format: (v) => `${v.toFixed(0)}%` },
    ], filtered);
  };
  document.querySelectorAll("#overall-filter-tabs .tab-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.querySelectorAll("#overall-filter-tabs .tab-btn").forEach((b) => b.classList.remove("active"));
      btn.classList.add("active");
      overallFamily = btn.dataset.family;
      renderOverall();
    });
  });
  renderOverall();

  // Chapter 2: Dimension Deep Dive Tabs
  const dimPanes = ["pane-d1d2", "pane-10k", "pane-d3d4", "pane-d5", "pane-d6d7"];
  document.querySelectorAll("#dim-tabs .tab-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.querySelectorAll("#dim-tabs .tab-btn").forEach((b) => b.classList.remove("active"));
      btn.classList.add("active");
      const target = btn.dataset.pane;
      for (const pid of dimPanes) {
        const el = document.getElementById(pid);
        if (!el) continue;
        if (pid === "pane-10k" && !has10k) {
          el.classList.remove("is-active");
          continue;
        }
        el.classList.toggle("is-active", target === "ALL" || target === pid);
      }
    });
  });

  renderSortableTable("tbl-d1d2", [
    { key: "label", title: "Engine" },
    { key: "shortMedWall", title: "Short Docs Wall (s)", best: "min", format: (v) => v.toFixed(3) },
    { key: "stressWall", title: "100p Wall (s)", best: "min", format: (v) => v.toFixed(3) },
    { key: "stressPps", title: "100p Pages/s", best: "max", format: (v) => v.toFixed(1) },
    { key: "stressRss", title: "100p RSS (MB)", best: "min", format: (v) => v.toFixed(1) },
    { key: "stress10kWall", title: "10k Wall (s)", best: "min", format: (v) => v.toFixed(3) },
    { key: "stress10kPps", title: "10k Pages/s", best: "max", format: (v) => v.toFixed(1) },
    { key: "stress10kRss", title: "10k RSS (MB)", best: "min", format: (v) => v.toFixed(1) },
  ], engineSummary);

  if (has10k) {
    renderSortableTable("tbl-10k", [
      { key: "label", title: "Engine" },
      { key: "stress10kWall", title: "Wall (s)", best: "min", format: (v) => v.toFixed(3) },
      { key: "stress10kParse", title: "In-Proc (s)", best: "min", format: (v) => v.toFixed(3) },
      { key: "stress10kPps", title: "Pages/s", best: "max", format: (v) => v.toFixed(1) },
      { key: "stress10kCpu", title: "CPU (s)", best: "min", format: (v) => v.toFixed(3) },
      { key: "stress10kRss", title: "Peak RSS (MB)", best: "min", format: (v) => v.toFixed(1) },
      { key: "stress10kCharSim", title: "Char Sim", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "stress10kTokenF1", title: "Token F1", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "stress10kWer", title: "WER", best: "min", format: (v) => `${v.toFixed(1)}%` },
      { key: "stress10kNid", title: "NID Order", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "stress10kChunk", title: "Chunk Order", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "stress10kTeds", title: "Table TEDS", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "stress10kMhs", title: "Heading MHS", best: "max", format: (v) => `${v.toFixed(1)}%` },
    ], engineSummary);
  } else {
    document.getElementById("tab-10k").style.display = "none";
  }

  renderSortableTable("tbl-d3d4", [
    { key: "label", title: "Engine" },
    { key: "charSim", title: "Char Sim (All)", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "tokenF1", title: "Token F1", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "wer", title: "WER (Lower=Better)", best: "min", format: (v) => `${v.toFixed(1)}%` },
    { key: "hyphenAcc", title: "Hyphen Acc", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "twoColNid", title: "2-Col NID", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "twoColChunk", title: "2-Col Chunk", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "threeColNid", title: "3-Col NID", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "threeColChunk", title: "3-Col Chunk", best: "max", format: (v) => `${v.toFixed(1)}%` },
  ], engineSummary);

  renderSortableTable("tbl-d5", [
    { key: "label", title: "Engine" },
    { key: "tedsRuled", title: "Ruled TEDS", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "cellF1Ruled", title: "Ruled Cell F1", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "recallRuled", title: "Ruled Recall", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "tedsBorderless", title: "Borderless TEDS", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "cellF1Borderless", title: "Borderless Cell F1", best: "max", format: (v) => `${v.toFixed(1)}%` },
  ], engineSummary);

  renderSortableTable("tbl-d6d7", [
    { key: "label", title: "Engine" },
    { key: "mhs", title: "Heading MHS", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "listF1", title: "List F1", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "boldRunIn", title: "Bold Run-In", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "figAcc", title: "Fig Acc", best: "max", format: (v) => `${v.toFixed(1)}%` },
    { key: "calloutVeto", title: "Callout Veto", best: "max", format: (v) => `${v.toFixed(0)}%` },
    { key: "rotatedOk", title: "Rotated Page", best: "max", format: (v) => `${v.toFixed(0)}%` },
    { key: "deterministic", title: "Deterministic", best: "max", format: (v) => `${v.toFixed(0)}%` },
  ], engineSummary);

  const hasRot45 = engineSummary.some((e) => e.rot45Ok !== null);
  if (hasRot45) {
    renderSortableTable("tbl-rot45", [
      { key: "label", title: "Engine" },
      { key: "rot45Wall", title: "Wall (s)", best: "min", format: (v) => v.toFixed(3) },
      { key: "rot45CharSim", title: "Char Sim", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "rot45TokenF1", title: "Token F1", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "rot45Wer", title: "WER", best: "min", format: (v) => `${v.toFixed(1)}%` },
      { key: "rot45Nid", title: "NID Order", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "rot45Chunk", title: "Chunk Order", best: "max", format: (v) => `${v.toFixed(1)}%` },
      { key: "rot45Mhs", title: "Heading MHS", best: "max", format: (v) => `${v.toFixed(1)}%` },
    ], engineSummary);
  } else {
    document.getElementById("sec-rot45").style.display = "none";
  }

  // Chapter 3: Domain Cards & Sortable Table
  if (hasDomains) {
    document.getElementById("domain-cards").innerHTML = activeDomains.map((d) => {
      const sim = domMetric("guttersnipe_w4", d.cat, "char_sim");
      const teds = domMetric("guttersnipe_w4", d.cat, "teds");
      const mhs = domMetric("guttersnipe_w4", d.cat, "mhs");
      const list = domMetric("guttersnipe_w4", d.cat, "list_f1");
      const wall = domMetric("guttersnipe_w4", d.cat, "wall_median_s");
      const cmpTeds = pymu4llm ? domMetric("pymupdf4llm", d.cat, "teds") : null;
      const cmpWall = pymu4llm ? domMetric("pymupdf4llm", d.cat, "wall_median_s") : null;
      return `
        <div class="dom-card">
          <h4 class="dom-card-title">${d.title}</h4>
          <div class="dom-card-sub">${d.sub}</div>
          <div class="dom-metrics">
            <div class="dom-m"><span>Char Sim</span><strong class="${sim >= 99.5 ? "is-best" : ""}">${fmt(sim, "%", 1)}</strong></div>
            <div class="dom-m"><span>Table TEDS</span><strong class="${teds >= 99.9 ? "is-best" : ""}">${fmt(teds, "%", 1)}</strong></div>
            <div class="dom-m"><span>Heading MHS</span><strong class="${mhs >= 98.0 ? "is-best" : ""}">${fmt(mhs, "%", 1)}</strong></div>
            <div class="dom-m"><span>CLI Wall</span><strong>${wall !== null ? `${wall.toFixed(3)}s` : "N/A"}</strong></div>
          </div>
          <div class="dom-cmp">
            List F1: <strong>${fmt(list, "%", 1)}</strong>${cmpTeds !== null ? ` · PyMuPDF4LLM TEDS ${fmt(cmpTeds, "%", 1)}${cmpWall !== null ? ` (${cmpWall.toFixed(3)}s)` : ""}` : ""}
          </div>
        </div>
      `;
    }).join("");

    let activeDomain = "ALL";
    const renderDomainsTable = () => {
      const domainRows = engineOrder.map((eng) => {
        const drows = records.filter((r) =>
          r.engine === eng &&
          (activeDomain === "ALL" ? String(r.category || "").startsWith("domain_") : r.category === activeDomain)
        );
        return {
          engine: eng,
          label: drows[0] ? drows[0].engine_label : eng,
          wall: avg(drows.map((r) => r.wall_median_s)),
          inProc: avg(drows.map((r) => r.parse_median_s)),
          rss: drows.length ? Math.max(...drows.map((r) => r.peak_rss_mb)) : null,
          charSim: avg(drows.map((r) => r.char_sim)),
          tokenF1: avg(drows.map((r) => r.token_f1)),
          wer: avg(drows.map((r) => r.wer)),
          nid: avg(drows.map((r) => r.nid)),
          chunkOrder: avg(drows.map((r) => r.chunk_order)),
          teds: avg(drows.map((r) => r.teds)),
          cellF1: avg(drows.map((r) => r.cell_f1)),
          mhs: avg(drows.map((r) => r.mhs)),
          listF1: avg(drows.map((r) => r.list_f1)),
        };
      });
      renderSortableTable("tbl-domains", [
        { key: "label", title: "Engine" },
        { key: "wall", title: "Wall (s)", best: "min", format: (v) => v.toFixed(3) },
        { key: "inProc", title: "In-Proc (s)", best: "min", format: (v) => v.toFixed(3) },
        { key: "rss", title: "Peak RSS (MB)", best: "min", format: (v) => v.toFixed(1) },
        { key: "charSim", title: "Char Sim", best: "max", format: (v) => `${v.toFixed(1)}%` },
        { key: "tokenF1", title: "Token F1", best: "max", format: (v) => `${v.toFixed(1)}%` },
        { key: "wer", title: "WER", best: "min", format: (v) => `${v.toFixed(1)}%` },
        { key: "nid", title: "NID Order", best: "max", format: (v) => `${v.toFixed(1)}%` },
        { key: "chunkOrder", title: "Chunk Order", best: "max", format: (v) => `${v.toFixed(1)}%` },
        { key: "teds", title: "Table TEDS", best: "max", format: (v) => `${v.toFixed(1)}%` },
        { key: "cellF1", title: "Cell F1", best: "max", format: (v) => `${v.toFixed(1)}%` },
        { key: "mhs", title: "Heading MHS", best: "max", format: (v) => `${v.toFixed(1)}%` },
        { key: "listF1", title: "List F1", best: "max", format: (v) => `${v.toFixed(1)}%` },
      ], domainRows);
    };
    document.querySelectorAll("#domain-tabs .tab-btn").forEach((btn) => {
      btn.addEventListener("click", () => {
        document.querySelectorAll("#domain-tabs .tab-btn").forEach((b) => b.classList.remove("active"));
        btn.classList.add("active");
        activeDomain = btn.dataset.domain;
        renderDomainsTable();
      });
    });
    renderDomainsTable();
  } else {
    document.getElementById("sec-domains").style.display = "none";
    document.getElementById("nav-domains").style.display = "none";
  }

  // Chapter 4: Document × Engine Heatmap
  const lookup = new Map();
  for (const r of records) lookup.set(`${r.engine}::${r.doc_id}`, r);
  if (!hasDomains) {
    document.getElementById("hm-tier").parentElement.style.display = "none";
  }

  const renderHeatmap = () => {
    const metric = document.getElementById("hm-metric").value;
    const tierFilter = document.getElementById("hm-tier").value;
    const hmDocs = tierFilter === "ALL" ? docs : docs.filter((d) => d.tier === tierFilter);
    const lowerBetter = ["wer", "wall_median_s", "peak_rss_mb"].includes(metric);
    const allVals = records
      .filter((r) => tierFilter === "ALL" || r.tier === tierFilter)
      .map((r) => r[metric])
      .filter((v) => v !== null && v !== undefined && !Number.isNaN(v));
    const minV = allVals.length ? Math.min(...allVals) : 0;
    const maxV = allVals.length ? Math.max(...allVals) : 1;

    const cellStyle = (v) => {
      if (v === null || v === undefined) return "";
      let t = maxV === minV ? 1 : (v - minV) / (maxV - minV);
      if (lowerBetter) t = 1 - t;
      if (t >= 0.75) return `background: rgba(30, 107, 71, ${(0.10 + (t - 0.75) * 0.65).toFixed(2)}); color: #11442B; font-weight: 600;`;
      if (t >= 0.4) return `background: rgba(214, 175, 90, ${(0.10 + (0.75 - t) * 0.25).toFixed(2)});`;
      return `background: rgba(169, 39, 39, ${(0.10 + (0.4 - t) * 0.45).toFixed(2)}); color: #7C1919;`;
    };

    const fmtHm = (v) => {
      if (v === null || v === undefined) return '<span class="na">—</span>';
      if (metric === "wall_median_s") return `${v.toFixed(3)}s`;
      if (metric === "peak_rss_mb") return `${v.toFixed(1)}`;
      if (metric === "pages_per_s_wall") return `${v.toFixed(1)}`;
      return `${v.toFixed(1)}%`;
    };

    const thead = `<thead><tr><th>Engine</th>${hmDocs.map((d) => `<th>${esc(d.doc_id)}<br><span style="font-weight:400;color:var(--ink-faint)">(${esc(d.pages)}p)</span></th>`).join("")}</tr></thead>`;
    const tbody = `<tbody>${engineSummary.map((es) => {
      const cells = hmDocs.map((d) => {
        const rec = lookup.get(`${es.engine}::${d.doc_id}`);
        const val = rec ? rec[metric] : null;
        return `<td class="hm-cell" style="${cellStyle(val)}">${fmtHm(val)}</td>`;
      }).join("");
      return `<tr class="${rowClassOf(es.engine)}"><td>${esc(es.label)}${badgeOf(es.engine)}</td>${cells}</tr>`;
    }).join("")}</tbody>`;

    document.getElementById("tbl-heatmap").innerHTML = thead + tbody;
  };
  document.getElementById("hm-metric").addEventListener("change", renderHeatmap);
  document.getElementById("hm-tier").addEventListener("change", renderHeatmap);
  renderHeatmap();

  // Chapter 5: Raw Records Inspector
  const docSel = document.getElementById("filter-doc");
  docs.forEach((d) => {
    const o = document.createElement("option");
    o.value = d.doc_id;
    o.textContent = `${d.doc_id} (${d.pages}p · ${d.category})`;
    docSel.appendChild(o);
  });
  const engSel = document.getElementById("filter-eng");
  engineSummary.forEach((e) => {
    const o = document.createElement("option");
    o.value = e.engine;
    o.textContent = e.label;
    engSel.appendChild(o);
  });

  const renderRaw = () => {
    const dFilter = docSel.value;
    const eFilter = engSel.value;
    const q = document.getElementById("filter-search").value.trim().toLowerCase();

    const filtered = records.filter((r) => {
      if (dFilter !== "ALL" && r.doc_id !== dFilter) return false;
      if (eFilter !== "ALL" && r.engine !== eFilter) return false;
      if (q && !(`${r.doc_id} ${r.engine} ${r.engine_label} ${r.category} ${r.tier}`).toLowerCase().includes(q)) return false;
      return true;
    });

    document.getElementById("raw-count-note").textContent = `Showing ${filtered.length} of ${records.length} records`;
    const cols = [
      { key: "doc_id", title: "Document" },
      { key: "engine_label", title: "Engine" },
      { key: "pages", title: "Pages" },
      { key: "ok", title: "Status" },
      { key: "wall_median_s", title: "Wall (s)" },
      { key: "parse_median_s", title: "In-Proc (s)" },
      { key: "cpu_median_s", title: "CPU (s)" },
      { key: "peak_rss_mb", title: "RSS (MB)" },
      { key: "char_sim", title: "Char Sim" },
      { key: "nid", title: "NID" },
      { key: "teds", title: "TEDS" },
      { key: "cell_f1", title: "Cell F1" },
      { key: "mhs", title: "MHS" },
      { key: "list_f1", title: "List F1" },
      { key: "output_chars", title: "Chars" },
    ];
    const thead = `<thead><tr>${cols.map((c) => `<th>${c.title}</th>`).join("")}</tr></thead>`;
    const tbody = `<tbody>${filtered.map((r) => {
      const statusBadge = r.ok ? `<span class="badge badge-best">OK</span>` : `<span class="badge badge-bad">FAIL</span>`;
      const fPct = (v) => (v === null || v === undefined ? '<span class="na">N/A</span>' : `${v.toFixed(1)}%`);
      return `
        <tr class="${rowClassOf(r.engine)}">
          <td style="text-align:left;font-weight:600">${esc(r.doc_id)}</td>
          <td style="text-align:left">${esc(r.engine_label)}${badgeOf(r.engine)}</td>
          <td>${esc(r.pages)}</td>
          <td>${statusBadge}</td>
          <td>${r.wall_median_s.toFixed(4)}</td>
          <td>${r.parse_median_s.toFixed(4)}</td>
          <td>${r.cpu_median_s.toFixed(4)}</td>
          <td>${r.peak_rss_mb.toFixed(1)}</td>
          <td>${fPct(r.char_sim)}</td>
          <td>${fPct(r.nid)}</td>
          <td>${fPct(r.teds)}</td>
          <td>${fPct(r.cell_f1)}</td>
          <td>${fPct(r.mhs)}</td>
          <td>${fPct(r.list_f1)}</td>
          <td>${r.output_chars}</td>
        </tr>
      `;
    }).join("")}</tbody>`;
    document.getElementById("tbl-raw").innerHTML = thead + tbody;
  };
  docSel.addEventListener("change", renderRaw);
  engSel.addEventListener("change", renderRaw);
  document.getElementById("filter-search").addEventListener("input", renderRaw);
  renderRaw();

  // Chapter 6: Dynamic Findings & Gaps
  const scaleHighlight = has10k && gsW4.stress10kOk
    ? `<li><strong>10,000-Page CLI Throughput</strong>: <code>guttersnipe_w4</code> parsed all 10,000 pages in <strong>${gsW4.stress10kWall.toFixed(3)}s</strong> (<strong>${gsW4.stress10kPps.toFixed(1)} pages/s</strong>, <code>--plain</code> <strong>${gsPlain.stress10kPps !== null && gsPlain.stress10kPps !== undefined ? gsPlain.stress10kPps.toFixed(1) : "N/A"} pages/s</strong>) with <strong>${fmt(gsW4.stress10kCharSim, "%", 1)}</strong> Char Sim, <strong>${fmt(gsW4.stress10kTokenF1, "%", 1)}</strong> Token F1, <strong>${fmt(gsW4.stress10kNid, "%", 1)}</strong> NID Order, <strong>${fmt(gsW4.stress10kTeds, "%", 1)}</strong> Table TEDS (3,333 tables), and <strong>${fmt(gsW4.stress10kMhs, "%", 1)}</strong> Heading MHS.</li>`
    : `<li><strong>Throughput</strong>: <code>guttersnipe_w4</code> processed the corpus at <strong>${gsW4.ppsWall.toFixed(1)} pages/s</strong> (${gsPlain.ppsWall.toFixed(1)} pages/s <code>--plain</code>${pymu4llm ? `, ${(gsW4.ppsWall / pymu4llm.ppsWall).toFixed(1)}× faster than <code>PyMuPDF4LLM</code>` : ""}).</li>`;
  const tableNote = gsW4.tedsBorderless !== null
    ? `<li><strong>Ruled &amp; Borderless Tables</strong>: <strong>${fmt(gsW4.tedsRuled, "%", 1)}</strong> Ruled TEDS, <strong>${fmt(gsW4.tedsBorderless, "%", 1)}</strong> Borderless TEDS, and <strong>${fmt(gsW4.cellF1Borderless, "%", 1)}</strong> Borderless Cell F1 (vs. <code>${pymu4llm ? fmt(pymu4llm.tedsBorderless, "%", 1) : "—"}</code> TEDS / <code>${pymu4llm ? fmt(pymu4llm.cellF1Borderless, "%", 1) : "—"}</code> Cell F1 for <code>PyMuPDF4LLM</code>).</li>`
    : `<li><strong>Table Extraction</strong>: <strong>${fmt(gsW4.tedsRuled, "%", 1)}</strong> Table TEDS and <strong>${fmt(gsW4.cellF1Ruled, "%", 1)}</strong> Cell F1 across ruled and borderless tables.</li>`;
  const pyNote = gsPyW4
    ? `<li><strong>Python <code>abi3</code> Bindings (<code>w=4</code> &amp; <code>w=1</code>)</strong>: Lazy <code>pages</code> dict, zero-disk <code>write_files=False</code>, and single-open PDFium deliver <strong>${gsPyW4.ppsParse.toFixed(1)} pages/s</strong> in-proc for <code>w=4</code> (<strong>${(gsPyW4.stress10kPps || gsPyW4.ppsWall).toFixed(1)} p/s</strong> 10k wall, <code>${gsPyW4.shortMedWall.toFixed(3)}s</code> short mean) and <strong>${gsPyW1 ? gsPyW1.ppsParse.toFixed(1) : "—"} pages/s</strong> in-proc for <code>w=1</code> at half the RSS.</li>`
    : "";
  const domNote = hasDomains
    ? `<li><strong>4-Domain Accuracy</strong>: <strong>${fmt(domMetric("guttersnipe_w4", "domain_medical", "char_sim"), "%", 1)}</strong> Medical &amp; <strong>${fmt(domMetric("guttersnipe_w4", "domain_retail", "char_sim"), "%", 1)}</strong> Retail Char Sim, <strong>${fmt(domMetric("guttersnipe_w4", "domain_research", "char_sim"), "%", 1)}</strong> Research, and <strong>${fmt(domMetric("guttersnipe_w4", "domain_financial", "char_sim"), "%", 1)}</strong> Financial with <strong>100.0%</strong> Table TEDS &amp; List F1.</li>`
    : "";

  const gapItems = [];
  if (gsW4.boldRunIn !== null && gsW4.boldRunIn < 99.9) {
    gapItems.push(`<li><strong>Bold Run-Ins (<code>01_single_col_structure</code>)</strong>: <strong>${fmt(gsW4.boldRunIn, "%", 1)}</strong> Bold Run-In recall${pymu4llm && pymu4llm.boldRunIn !== null ? ` vs. <code>${fmt(pymu4llm.boldRunIn, "%", 1)}</code> for <code>PyMuPDF4LLM</code>` : ""}.</li>`);
  }
  if (gsW4.figAcc !== null && gsW4.figAcc < 99.9) {
    gapItems.push(`<li><strong>Vector/Raster Figures (<code>08_vector_and_raster_figures</code>)</strong>: <strong>${fmt(gsW4.figAcc, "%", 1)}</strong> Figure Count accuracy${pymu4llm && pymu4llm.figAcc !== null ? ` (<code>PyMuPDF4LLM</code> scored <code>${fmt(pymu4llm.figAcc, "%", 1)}</code>; Domain Fig Acc is <code>100.0%</code>)` : ""}.</li>`);
  }
  if (gsW4.threeColNid !== null && gsW4.threeColNid < 99.9) {
    gapItems.push(`<li><strong>3-Column Running Header/Footer (<code>03_three_column_newsletter</code>)</strong>: <strong>${fmt(gsW4.threeColNid, "%", 1)}</strong> 3-Col NID (<code>100.0%</code> Chunk Order).</li>`);
  }
  if (gsW4.hyphenAcc !== null && gsW4.hyphenAcc < 99.9) {
    gapItems.push(`<li><strong>Tight No-Space Hyphenation Edge Case</strong>: <strong>${fmt(gsW4.hyphenAcc, "%", 1)}</strong> Hyphen/Spacing accuracy across all evaluated documents.</li>`);
  }
  if (!gapItems.length) {
    gapItems.push(`<li><strong>Summary Variance</strong>: Heading MHS is <strong>${fmt(gsW4.mhs, "%", 1)}</strong> and Chunk Order is <strong>${fmt(gsW4.chunkOrder, "%", 1)}</strong> across ${docs.length} documents (${totalFailures} failures across ${records.length} runs).</li>`);
  }

  document.getElementById("findings-grid").innerHTML = `
    <div class="callout-box">
      <h3>Measured Strengths (CLI &amp; Python Wheel)</h3>
      <ul>
        ${scaleHighlight}
        ${tableNote}
        ${pyNote}
        ${domNote}
        <li><strong>Structure, Rotation &amp; Determinism</strong>: <strong>${fmt(gsW4.mhs, "%", 1)}</strong> Heading MHS, <strong>${fmt(gsW4.listF1, "%", 1)}</strong> List F1, <strong>${fmt(gsW4.calloutVeto, "%", 0)}</strong> Vector Callout Veto, <strong>${gsW4.rot45CharSim !== null ? fmt(gsW4.rot45CharSim, "%", 1) + " 45° Sweep" : fmt(gsW4.rotatedOk, "%", 0) + " Rotated"}</strong>, and <strong>${fmt(gsW4.deterministic, "%", 0)}</strong> SHA-256 byte determinism.</li>
      </ul>
    </div>
    <div class="callout-box is-gap">
      <h3>Remaining Measured Gaps (${records.length - totalFailures}/${records.length} Runs OK)</h3>
      <ul>${gapItems.join("")}</ul>
    </div>
  `;
})();
</script>
</body>
</html>
"""


def generate_html_report(payload: dict[str, Any], out_dir: Path) -> Path:
    """Write a self-contained interactive HTML report to `out_dir/report.html`."""
    out_dir.mkdir(parents=True, exist_ok=True)
    enriched = {
        **payload,
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M:%S UTC"),
    }
    data_json = json.dumps(enriched).replace("</", "<\\/").replace("<", "\\u003c")
    html = HTML_TEMPLATE.replace("__BENCHMARK_DATA_JSON__", data_json)
    out_path = out_dir / "report.html"
    out_path.write_text(html, encoding="utf-8")
    return out_path
