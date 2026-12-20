"""All-dimensions scoring engine for PDF parsers (D3-D7; D1-D2 live in runner.py)."""

from __future__ import annotations

import re
from collections import Counter, defaultdict, deque
from typing import Any

from rapidfuzz import distance as rf_dist
from rapidfuzz import fuzz


def strip_markdown_to_text(text: str, is_markdown: bool = True) -> str:
    """Normalize Markdown or plain text to clean prose for text/order scoring."""
    if not text:
        return ""
    out = text
    if is_markdown:
        # Remove HTML comments (PAGE_ID, Blank page, etc.)
        out = re.sub(r"<!--.*?-->", " ", out, flags=re.S)
        # Remove Markdown image embeds ![alt](path)
        out = re.sub(r"!\[[^\]]*\]\([^)]*\)", " ", out)
        # Unwrap links [text](url) -> text
        out = re.sub(r"\[([^\]]+)\]\([^)]*\)", r"\1", out)
        # Strip HTML table tags and attributes symmetrically with GFM pipes
        out = re.sub(r"</?(?:table|thead|tbody|tfoot|colgroup|col|caption|tr|th|td)\b[^>]*>", " ", out, flags=re.I)
        # Strip list bullets and ordered markers before heading hashes so
        # numbered headings like "## 1. Introduction" keep "1. ".
        out = re.sub(r"^\s{0,6}(?:[-*+]|\d+\.)\s+", "", out, flags=re.M)
        # Strip heading markers
        out = re.sub(r"^\s{0,3}#{1,6}\s+", "", out, flags=re.M)
        # Remove table separator rows like | --- | --- |
        out = re.sub(r"^\s*\|?[\s:\-|]+\|?\s*$", " ", out, flags=re.M)
        # Unescape pipes and replace table pipes with spaces
        out = out.replace("\\|", "|").replace("|", " ")
        # Strip bold/italic/code markers
        out = re.sub(r"[*_`]+", "", out)
    # Collapse whitespace
    out = re.sub(r"\s+", " ", out).strip()
    return out


def tokenize_words(text: str) -> list[str]:
    """Tokenize normalized text into lowercase alphanumeric/hyphen words."""
    return re.findall(r"[\w'-]+", text.lower())


def parse_markdown_headings(md: str) -> list[dict[str, Any]]:
    headings: list[dict[str, Any]] = []
    in_fence = False
    for line in md.splitlines():
        s = line.strip()
        if s.startswith("```"):
            in_fence = not in_fence
            continue
        if in_fence:
            continue
        m = re.match(r"^(#{1,6})\s+(.+?)\s*$", s)
        if m:
            txt = re.sub(r"[*_`]+", "", m.group(2)).strip()
            headings.append({"level": len(m.group(1)), "text": txt})
    return headings


def parse_markdown_lists(md: str) -> list[dict[str, Any]]:
    items: list[dict[str, Any]] = []
    in_fence = False
    for line in md.splitlines():
        s = line.strip()
        if s.startswith("```"):
            in_fence = not in_fence
            continue
        if in_fence:
            continue
        m_ord = re.match(r"^(\d+)\.\s+(.+)$", s)
        if m_ord:
            items.append({"ordered": True, "text": re.sub(r"[*_`]+", "", m_ord.group(2)).strip()})
            continue
        m_bul = re.match(r"^[-*+]\s+(.+)$", s)
        if m_bul:
            items.append({"ordered": False, "text": re.sub(r"[*_`]+", "", m_bul.group(1)).strip()})
    return items


def parse_markdown_tables(md: str) -> list[list[list[str]]]:
    """Extract GFM pipe tables and HTML <table> blocks as 2D cell grids."""
    tables: list[list[list[str]]] = []
    lines = md.splitlines()
    i = 0
    while i < len(lines) - 1:
        if (
            "|" in lines[i]
            and re.match(r"^\s*\|?[\s:\-|]+\|?\s*$", lines[i + 1])
            and "-" in lines[i + 1]
        ):
            raw_rows = [lines[i]]
            j = i + 2
            while j < len(lines) and "|" in lines[j] and lines[j].strip():
                raw_rows.append(lines[j])
                j += 1
            rows: list[list[str]] = []
            for r in raw_rows:
                s = r.strip()
                if s.startswith("|"):
                    s = s[1:]
                if s.endswith("|"):
                    s = s[:-1]
                cells = [c.strip().replace("\\|", "|") for c in re.split(r"(?<!\\)\|", s)]
                rows.append(cells)
            if len(rows) >= 2:
                tables.append(rows)
            i = j
            continue
        i += 1
    if "<table" in md.lower():
        from bs4 import BeautifulSoup

        soup = BeautifulSoup(md, "html.parser")
        for tbl in soup.find_all("table"):
            rows = []
            for tr in tbl.find_all("tr"):
                cells = tr.find_all(["th", "td"], recursive=False)
                if not cells:
                    cells = tr.find_all(["th", "td"])
                row = [" ".join(c.get_text(" ").split()) for c in cells]
                if row:
                    rows.append(row)
            if len(rows) >= 2:
                tables.append(rows)
    return tables


LARGE_TEXT_CHAR_THRESHOLD = 80_000
LARGE_WORD_THRESHOLD = 15_000
LARGE_BLOCK_COUNT = 100


def _chunked_char_sim(norm_pred: str, norm_gt: str, blocks: int = LARGE_BLOCK_COUNT) -> float:
    """Fast O(N) block-wise character similarity for very large documents."""
    if not norm_pred and not norm_gt:
        return 100.0
    if not norm_pred or not norm_gt:
        return 0.0
    weighted = 0.0
    total_w = 0
    lp, lg = len(norm_pred), len(norm_gt)
    for i in range(blocks):
        a = norm_pred[(i * lp) // blocks : ((i + 1) * lp) // blocks]
        b = norm_gt[(i * lg) // blocks : ((i + 1) * lg) // blocks]
        w = max(len(a), len(b), 1)
        weighted += float(fuzz.ratio(a, b)) * w
        total_w += w
    return round(weighted / total_w, 2)


def _chunked_word_edits_and_nid(
    pred_words: list[str],
    gt_words: list[str],
    blocks: int = LARGE_BLOCK_COUNT,
) -> tuple[int, float]:
    """Fast block-wise Levenshtein edits and Indel NID for very large token streams."""
    if not pred_words and not gt_words:
        return 0, 100.0
    if not pred_words or not gt_words:
        return max(len(pred_words), len(gt_words)), 0.0
    edits = 0
    nid_weighted = 0.0
    total_w = 0
    lp, lg = len(pred_words), len(gt_words)
    for i in range(blocks):
        a = pred_words[(i * lp) // blocks : ((i + 1) * lp) // blocks]
        b = gt_words[(i * lg) // blocks : ((i + 1) * lg) // blocks]
        edits += int(rf_dist.Levenshtein.distance(a, b))
        w = max(len(a), len(b), 1)
        nid_weighted += float(rf_dist.Indel.normalized_similarity(a, b)) * 100.0 * w
        total_w += w
    return edits, round(nid_weighted / total_w, 2)


# --- D3: Text fidelity ------------------------------------------------------

def score_text_fidelity(pred_raw: str, gt_spec: dict[str, Any], is_markdown: bool) -> dict[str, float | None]:
    gt_plain = gt_spec.get("plain_text", "")
    if not gt_plain.strip():
        return {"char_sim": None, "token_f1": None, "wer": None, "hyphen_acc": None}

    norm_pred = strip_markdown_to_text(pred_raw, is_markdown=is_markdown)
    norm_gt = strip_markdown_to_text(gt_plain, is_markdown=False)

    if max(len(norm_pred), len(norm_gt)) > LARGE_TEXT_CHAR_THRESHOLD:
        char_sim = _chunked_char_sim(norm_pred, norm_gt)
    else:
        char_sim = round(float(fuzz.ratio(norm_pred, norm_gt)), 2)

    pred_words = tokenize_words(norm_pred)
    gt_words = tokenize_words(norm_gt)
    c_pred = Counter(pred_words)
    c_gt = Counter(gt_words)
    overlap = sum((c_pred & c_gt).values())
    prec = overlap / len(pred_words) if pred_words else 0.0
    rec = overlap / len(gt_words) if gt_words else 0.0
    token_f1 = round((2 * prec * rec / (prec + rec)) * 100.0, 2) if (prec + rec) > 0 else 0.0

    # Word Error Rate (0..100+ error %)
    if gt_words:
        if max(len(pred_words), len(gt_words)) > LARGE_WORD_THRESHOLD:
            word_edits, _ = _chunked_word_edits_and_nid(pred_words, gt_words)
        else:
            word_edits = rf_dist.Levenshtein.distance(pred_words, gt_words)
        wer = round((word_edits / len(gt_words)) * 100.0, 2)
    else:
        wer = 0.0

    # Hyphenation & tight-spacing checks
    hy_spec = gt_spec.get("hyphen_tests", {})
    rejoin = hy_spec.get("rejoin_expected", [])
    preserve = hy_spec.get("preserve_hyphen", [])
    hy_total = len(rejoin) + len(preserve)
    hyphen_acc: float | None = None
    if hy_total > 0:
        low_pred = norm_pred.lower()
        hits = 0
        for w in rejoin:
            if w.lower() in low_pred:
                hits += 1
        for w in preserve:
            if w.lower() in low_pred:
                hits += 1
        hyphen_acc = round((hits / hy_total) * 100.0, 2)

    return {
        "char_sim": char_sim,
        "token_f1": token_f1,
        "wer": wer,
        "hyphen_acc": hyphen_acc,
    }


# --- D4: Reading order ------------------------------------------------------

def score_reading_order(pred_raw: str, gt_spec: dict[str, Any], is_markdown: bool) -> dict[str, float | None]:
    gt_plain = gt_spec.get("plain_text", "")
    chunks = gt_spec.get("ordered_chunks", [])
    if not gt_plain.strip():
        return {"nid": None, "chunk_order": None}

    norm_pred = strip_markdown_to_text(pred_raw, is_markdown=is_markdown)
    norm_gt = strip_markdown_to_text(gt_plain, is_markdown=False)
    pred_words = tokenize_words(norm_pred)
    gt_words = tokenize_words(norm_gt)

    if gt_words or pred_words:
        if max(len(pred_words), len(gt_words)) > LARGE_WORD_THRESHOLD:
            _, nid = _chunked_word_edits_and_nid(pred_words, gt_words)
        else:
            nid = round(float(rf_dist.Indel.normalized_similarity(pred_words, gt_words)) * 100.0, 2)
    else:
        nid = 100.0

    chunk_order: float | None = None
    if len(chunks) >= 2:
        sampled_chunks = (
            [chunks[(i * (len(chunks) - 1)) // 249] for i in range(250)]
            if len(chunks) > 250
            else chunks
        )
        positions: list[int] = []
        low_pred = norm_pred.lower()
        cursor = 0
        for ch in sampled_chunks:
            ch_norm = strip_markdown_to_text(ch, is_markdown=False).lower()
            # Anchor using first 6 words (or full chunk if shorter)
            anchor_words = ch_norm.split()[:6]
            anchor = " ".join(anchor_words)
            idx = low_pred.find(anchor, cursor) if anchor else -1
            if idx < 0 and anchor and cursor > 0:
                idx = low_pred.find(anchor)
            if idx < 0 and len(anchor_words) >= 3 and len(low_pred) <= LARGE_TEXT_CHAR_THRESHOLD:
                # Fallback: partial fuzzy alignment over windows (skip scan on multi-MB docs)
                idx = _fuzzy_find_chunk(low_pred, ch_norm)
            if idx >= 0:
                positions.append(idx)
                cursor = idx

        recall = len(positions) / len(sampled_chunks)
        if len(positions) >= 2:
            concordant = 0
            total_pairs = 0
            for i in range(len(positions)):
                for j in range(i + 1, len(positions)):
                    total_pairs += 1
                    if positions[i] < positions[j]:
                        concordant += 1
            order_ratio = concordant / total_pairs
        elif len(positions) == 1:
            order_ratio = 1.0
        else:
            order_ratio = 0.0
        chunk_order = round(order_ratio * recall * 100.0, 2)

    return {"nid": nid, "chunk_order": chunk_order}


def _fuzzy_find_chunk(haystack: str, needle: str) -> int:
    """Locate approximate start index of `needle` inside `haystack`."""
    n_words = needle.split()
    if len(n_words) < 3:
        return -1
    mid_anchor = " ".join(n_words[len(n_words) // 3 : len(n_words) // 3 + 3])
    pos = haystack.find(mid_anchor)
    if pos >= 0:
        return pos
    # Try last 3 words
    tail_anchor = " ".join(n_words[-3:])
    return haystack.find(tail_anchor)


# --- D5: Table quality (TEDS + Cell Adjacency F1) ---------------------------

def _table_tree_size(rows: list[list[str]]) -> int:
    # 1 root <table> + len(rows) <tr> + sum(len(r)) <td>
    return 1 + len(rows) + sum(len(r) for r in rows)


def _cell_distance(a: str, b: str) -> float:
    na = re.sub(r"\s+", " ", a).strip().lower()
    nb = re.sub(r"\s+", " ", b).strip().lower()
    if na == nb:
        return 0.0
    if not na or not nb:
        return 1.0
    return 1.0 - float(rf_dist.Levenshtein.normalized_similarity(na, nb))


def _row_edit_cost(r1: list[str], r2: list[str]) -> float:
    """Minimum edit cost between two rows of <td> cells via DP."""
    m, n = len(r1), len(r2)
    dp = [[0.0] * (n + 1) for _ in range(m + 1)]
    for i in range(1, m + 1):
        dp[i][0] = float(i)
    for j in range(1, n + 1):
        dp[0][j] = float(j)
    for i in range(1, m + 1):
        for j in range(1, n + 1):
            cost_sub = _cell_distance(r1[i - 1], r2[j - 1])
            dp[i][j] = min(
                dp[i - 1][j] + 1.0,
                dp[i][j - 1] + 1.0,
                dp[i - 1][j - 1] + cost_sub,
            )
    return dp[m][n]


def compute_teds(pred_rows: list[list[str]], gt_rows: list[list[str]]) -> float:
    """Tree Edit Distance-based Similarity (0..100) for two table grids."""
    if not pred_rows and not gt_rows:
        return 100.0
    if not pred_rows or not gt_rows:
        return 0.0
    m, n = len(pred_rows), len(gt_rows)
    dp = [[0.0] * (n + 1) for _ in range(m + 1)]
    for i in range(1, m + 1):
        dp[i][0] = dp[i - 1][0] + 1.0 + len(pred_rows[i - 1])
    for j in range(1, n + 1):
        dp[0][j] = dp[0][j - 1] + 1.0 + len(gt_rows[j - 1])
    for i in range(1, m + 1):
        for j in range(1, n + 1):
            del_cost = 1.0 + len(pred_rows[i - 1])
            ins_cost = 1.0 + len(gt_rows[j - 1])
            sub_cost = _row_edit_cost(pred_rows[i - 1], gt_rows[j - 1])
            dp[i][j] = min(
                dp[i - 1][j] + del_cost,
                dp[i][j - 1] + ins_cost,
                dp[i - 1][j - 1] + sub_cost,
            )
    denom = max(_table_tree_size(pred_rows), _table_tree_size(gt_rows))
    return round(max(0.0, 1.0 - dp[m][n] / denom) * 100.0, 2)


def _cell_adj_pairs(rows: list[list[str]]) -> Counter[tuple[str, str, str]]:
    pairs: Counter[tuple[str, str, str]] = Counter()
    norm = [[re.sub(r"\s+", " ", c).strip().lower() for c in r] for r in rows]
    for r_idx, row in enumerate(norm):
        for c_idx, val in enumerate(row):
            if c_idx + 1 < len(row):
                pairs[(val, row[c_idx + 1], "H")] += 1
            if r_idx + 1 < len(norm) and c_idx < len(norm[r_idx + 1]):
                pairs[(val, norm[r_idx + 1][c_idx], "V")] += 1
    return pairs


def score_tables(
    pred_raw: str,
    explicit_tables: list[list[list[str]]] | None,
    gt_spec: dict[str, Any],
    supports_tables: bool,
) -> dict[str, float | None]:
    gt_tables = gt_spec.get("tables", [])
    if not gt_tables:
        return {"teds": None, "cell_f1": None, "table_recall": None}
    if not supports_tables:
        return {"teds": None, "cell_f1": None, "table_recall": None}

    pred_tables = explicit_tables if explicit_tables is not None else parse_markdown_tables(pred_raw)
    if not pred_tables:
        return {"teds": 0.0, "cell_f1": 0.0, "table_recall": 0.0}

    # Fast O(N) exact table grid matching before DP fallback
    def _table_key(rows: list[list[str]]) -> tuple[tuple[str, ...], ...]:
        return tuple(tuple(re.sub(r"\s+", " ", c).strip().lower() for c in r) for r in rows)

    pred_by_key: dict[tuple[tuple[str, ...], ...], deque[int]] = defaultdict(deque)
    for p_idx, p_rows in enumerate(pred_tables):
        pred_by_key[_table_key(p_rows)].append(p_idx)

    used_pred: set[int] = set()
    teds_scores: list[float] = [0.0] * len(gt_tables)
    f1_scores: list[float] = [0.0] * len(gt_tables)
    detected = 0
    unmatched_gt: list[int] = []

    for g_idx, gt_t in enumerate(gt_tables):
        key = _table_key(gt_t["rows"])
        bucket = pred_by_key.get(key)
        if bucket:
            p_idx = bucket.popleft()
            used_pred.add(p_idx)
            teds_scores[g_idx] = 100.0
            f1_scores[g_idx] = 100.0
            detected += 1
        else:
            unmatched_gt.append(g_idx)

    if unmatched_gt:
        rem_pred = [i for i in range(len(pred_tables)) if i not in used_pred]
        use_window = (len(unmatched_gt) * len(rem_pred)) > 4000
        for g_idx in unmatched_gt:
            gt_rows = gt_tables[g_idx]["rows"]
            best_idx = -1
            best_teds = -1.0
            if use_window and rem_pred:
                est_pos = int(g_idx * len(rem_pred) / max(len(gt_tables), 1))
                lo = max(0, est_pos - 40)
                hi = min(len(rem_pred), est_pos + 40)
                cand_indices = rem_pred[lo:hi]
            else:
                cand_indices = rem_pred
            for p_idx in cand_indices:
                if p_idx in used_pred:
                    continue
                t = compute_teds(pred_tables[p_idx], gt_rows)
                if t > best_teds:
                    best_teds = t
                    best_idx = p_idx
            if best_idx >= 0:
                used_pred.add(best_idx)
                teds_scores[g_idx] = best_teds
                if best_teds >= 40.0:
                    detected += 1
                p_pairs = _cell_adj_pairs(pred_tables[best_idx])
                g_pairs = _cell_adj_pairs(gt_rows)
                ov = sum((p_pairs & g_pairs).values())
                pr = ov / sum(p_pairs.values()) if p_pairs else 0.0
                rc = ov / sum(g_pairs.values()) if g_pairs else 0.0
                f1_scores[g_idx] = (2 * pr * rc / (pr + rc) * 100.0) if (pr + rc) > 0 else 0.0

    return {
        "teds": round(sum(teds_scores) / len(teds_scores), 2),
        "cell_f1": round(sum(f1_scores) / len(f1_scores), 2),
        "table_recall": round((detected / len(gt_tables)) * 100.0, 2),
    }


# --- D6: Markdown structure (MHS + lists + bold run-in) ---------------------

def score_structure(
    pred_raw: str,
    gt_spec: dict[str, Any],
    supports_markdown: bool,
) -> dict[str, float | None]:
    if not supports_markdown:
        return {"mhs": None, "list_f1": None, "bold_runin_recall": None}

    gt_headings = gt_spec.get("headings", [])
    mhs: float | None = None
    if gt_headings:
        pred_headings = parse_markdown_headings(pred_raw)
        if not pred_headings:
            mhs = 0.0
        else:
            used: set[int] = set()
            text_hits = 0.0
            level_hits = 0.0
            pred_h_norm = [re.sub(r"\s+", " ", ph["text"]).strip().lower() for ph in pred_headings]
            pred_h_by_txt: dict[str, deque[int]] = defaultdict(deque)
            for j, p_txt in enumerate(pred_h_norm):
                pred_h_by_txt[p_txt].append(j)

            unmatched_h: list[tuple[int, dict[str, Any], str]] = []
            for gh_idx, gh in enumerate(gt_headings):
                g_txt = re.sub(r"\s+", " ", gh["text"]).strip().lower()
                bucket = pred_h_by_txt.get(g_txt)
                if bucket:
                    j = bucket.popleft()
                    used.add(j)
                    text_hits += 1.0
                    if pred_headings[j]["level"] == gh["level"]:
                        level_hits += 1.0
                    else:
                        diff = abs(pred_headings[j]["level"] - gh["level"])
                        level_hits += max(0.0, 1.0 - 0.5 * diff)
                else:
                    unmatched_h.append((gh_idx, gh, g_txt))

            if unmatched_h:
                rem_h = [j for j in range(len(pred_headings)) if j not in used]
                use_win_h = (len(unmatched_h) * len(rem_h)) > 10_000
                for gh_idx, gh, g_txt in unmatched_h:
                    best_j = -1
                    best_sim = 0.0
                    if use_win_h and rem_h:
                        est = int(gh_idx * len(rem_h) / max(len(gt_headings), 1))
                        cands = rem_h[max(0, est - 50) : min(len(rem_h), est + 50)]
                    else:
                        cands = rem_h
                    for j in cands:
                        if j in used:
                            continue
                        sim = fuzz.ratio(pred_h_norm[j], g_txt) / 100.0
                        if sim > best_sim:
                            best_sim = sim
                            best_j = j
                    if best_j >= 0 and best_sim >= 0.75:
                        used.add(best_j)
                        text_hits += best_sim
                        if pred_headings[best_j]["level"] == gh["level"]:
                            level_hits += 1.0
                        else:
                            diff = abs(pred_headings[best_j]["level"] - gh["level"])
                            level_hits += max(0.0, 1.0 - 0.5 * diff)

            prec_t = text_hits / len(pred_headings)
            rec_t = text_hits / len(gt_headings)
            f1_text = (2 * prec_t * rec_t / (prec_t + rec_t)) if (prec_t + rec_t) > 0 else 0.0

            prec_l = level_hits / len(pred_headings)
            rec_l = level_hits / len(gt_headings)
            f1_lvl = (2 * prec_l * rec_l / (prec_l + rec_l)) if (prec_l + rec_l) > 0 else 0.0
            mhs = round(((f1_text + f1_lvl) / 2.0) * 100.0, 2)

    gt_lists = gt_spec.get("list_items", [])
    list_f1: float | None = None
    if gt_lists:
        pred_lists = parse_markdown_lists(pred_raw)
        if not pred_lists:
            list_f1 = 0.0
        else:
            used_l: set[int] = set()
            hits = 0.0
            pred_l_norm = [re.sub(r"\s+", " ", pl["text"]).strip().lower() for pl in pred_lists]
            pred_l_by_txt: dict[str, deque[int]] = defaultdict(deque)
            for j, p_txt in enumerate(pred_l_norm):
                pred_l_by_txt[p_txt].append(j)

            unmatched_l: list[tuple[int, dict[str, Any], str]] = []
            for gl_idx, gl in enumerate(gt_lists):
                g_txt = re.sub(r"\s+", " ", gl["text"]).strip().lower()
                bucket = pred_l_by_txt.get(g_txt)
                if bucket:
                    j = bucket.popleft()
                    used_l.add(j)
                    type_bonus = 1.0 if pred_lists[j]["ordered"] == gl["ordered"] else 0.7
                    hits += type_bonus
                else:
                    unmatched_l.append((gl_idx, gl, g_txt))

            if unmatched_l:
                rem_l = [j for j in range(len(pred_lists)) if j not in used_l]
                use_win_l = (len(unmatched_l) * len(rem_l)) > 10_000
                for gl_idx, gl, g_txt in unmatched_l:
                    best_j = -1
                    best_sim = 0.0
                    if use_win_l and rem_l:
                        est = int(gl_idx * len(rem_l) / max(len(gt_lists), 1))
                        cands = rem_l[max(0, est - 50) : min(len(rem_l), est + 50)]
                    else:
                        cands = rem_l
                    for j in cands:
                        if j in used_l:
                            continue
                        sim = fuzz.ratio(pred_l_norm[j], g_txt) / 100.0
                        if sim > best_sim:
                            best_sim = sim
                            best_j = j
                    if best_j >= 0 and best_sim >= 0.70:
                        used_l.add(best_j)
                        type_bonus = 1.0 if pred_lists[best_j]["ordered"] == gl["ordered"] else 0.7
                        hits += best_sim * type_bonus
            p_l = hits / len(pred_lists)
            r_l = hits / len(gt_lists)
            list_f1 = round((2 * p_l * r_l / (p_l + r_l) * 100.0) if (p_l + r_l) > 0 else 0.0, 2)

    gt_runins = gt_spec.get("bold_run_ins", [])
    bold_recall: float | None = None
    if gt_runins:
        found = 0
        for r in gt_runins:
            pat = re.escape(r.rstrip(":"))
            if re.search(rf"\*\*{pat}[:.]?\*\*", pred_raw, flags=re.I):
                found += 1
        bold_recall = round((found / len(gt_runins)) * 100.0, 2)

    return {"mhs": mhs, "list_f1": list_f1, "bold_runin_recall": bold_recall}


# --- D7: Visual assets & edge-case checks -----------------------------------

def score_visuals_and_edges(
    pred_raw: str,
    images_extracted: int | None,
    gt_spec: dict[str, Any],
    is_markdown: bool,
) -> dict[str, Any]:
    expected_figs = gt_spec.get("expected_figures")
    fig_acc: float | None = None
    if expected_figs is not None and images_extracted is not None:
        if expected_figs == 0 and images_extracted == 0:
            fig_acc = 100.0
        elif max(expected_figs, images_extracted) > 0:
            fig_acc = round(
                max(0.0, 1.0 - abs(images_extracted - expected_figs) / max(expected_figs, images_extracted))
                * 100.0,
                2,
            )

    edge = gt_spec.get("edge_expectations", {})
    callout = edge.get("callout_text_preserved")
    callout_ok: bool | None = None
    if callout:
        norm_p = strip_markdown_to_text(pred_raw, is_markdown=is_markdown).lower()
        norm_c = strip_markdown_to_text(callout, is_markdown=False).lower()
        callout_ok = fuzz.partial_ratio(norm_c, norm_p) >= 85.0

    rotated = edge.get("rotated_text")
    rotated_ok: bool | None = None
    if rotated:
        norm_p = strip_markdown_to_text(pred_raw, is_markdown=is_markdown).lower()
        norm_r = strip_markdown_to_text(rotated, is_markdown=False).lower()
        rotated_ok = fuzz.partial_ratio(norm_r, norm_p) >= 80.0

    return {
        "figure_count_acc": fig_acc,
        "callout_preserved": callout_ok,
        "rotated_ok": rotated_ok,
    }
