"""Type stubs for the native extension module.

Mirrors `src/python.rs`. Every `ParseResult` attribute is read-only.
"""

from collections.abc import Callable, Sequence
import os
from typing import Any, Final

HighlightColor = str | Sequence[int]
EmbedFn = Callable[[list[str]], list[list[float]]]

class ParseResult:
    """Result of a `parse()` call: the rendered Markdown plus run metrics."""

    #: The assembled document.
    markdown: Final[str]
    #: Per-page Markdown, ``{"<stem>_page_<n>": text}``, in page order. The keys
    #: are the same page ids as the ``<!-- PAGE_ID: -->`` markers in the file.
    #: Every page is present; a failed page holds the same
    #: ``<!-- Failed to parse page n: ... -->`` comment the file holds.
    pages: Final[dict[str, str]]
    #: Structured document elements (``heading``, ``paragraph``, ``list_item``,
    #: ``table``, ``figure``, ``ocr``) with ``bbox``, optional ``lines``, and table span grids.
    blocks: Final[list[dict[str, Any]]]
    #: Per-page dimensions ``[(width, height), ...]`` in PDF points, indexed by ``page - 1``.
    page_sizes: Final[list[tuple[float, float]]]
    #: Path the Markdown was written to.
    output_md_path: Final[str]
    #: Directory holding the Markdown and ``extracted_assets/``.
    output_dir: Final[str]
    #: Directory holding the figure crops.
    assets_dir: Final[str]
    #: Pages that fell back to LLM vision OCR.
    pages_scanned: Final[int]
    #: Summed worker-seconds of local PDFium parsing.
    local_secs: Final[float]
    #: Summed request-seconds spent in the LLM page fallback.
    fallback_secs: Final[float]
    #: Figure-summary cache hits.
    cache_hits: Final[int]
    #: Figure-summary cache misses.
    cache_misses: Final[int]
    #: Pages that failed to parse. ``0`` is a clean run.
    failures: Final[int]
    #: Total figure summaries produced.
    total_image_summaries: Final[int]

    def chunks(
        self,
        max_tokens: int | None = None,
        overlap: int = 0,
        *,
        strategy: str = "structure",
        chunk_size: int | None = None,
        size_unit: str = "tokens",
        min_chunk_size: int = 0,
        keep_tables_atomic: bool = True,
        keep_figures_atomic: bool = True,
        include_heading_path: bool = True,
        prepend_heading_path: bool = False,
        separators: list[str] | None = None,
        pages_per_chunk: int = 1,
        page_overlap: int = 0,
        spatial_gap_pt: float = 24.0,
        column_jump_pt: float = 80.0,
        parent_size: int = 1024,
        parent_overlap: int = 128,
        child_size: int = 256,
        child_overlap: int = 32,
        similarity_threshold: float | None = None,
        similarity_percentile: float | None = None,
        buffer_size: int = 1,
        lexical_fallback: bool = False,
        embedding_base_url: str | None = None,
        embedding_api_key: str | None = None,
        embedding_model: str | None = None,
        embed_fn: EmbedFn | None = None,
    ) -> list[dict[str, Any]]:
        """Group ``blocks`` into configurable RAG chunks with line-accurate ``highlights``.

        Legacy calls ``chunks(max_tokens=384, overlap=0)`` continue to work identically.
        """
        ...

    def highlight_chunk(
        self,
        chunk: dict[str, Any] | int | list[dict[str, Any]],
        *,
        dpi: int = 150,
        color: HighlightColor | None = None,
        border_color: HighlightColor | None = None,
        padding_pt: float = 1.5,
        merge_adjacent_lines: bool = False,
        crop_margin_pt: float | None = None,
        save_dir: str | os.PathLike[str] | None = None,
        prefix: str | None = None,
    ) -> dict[int, bytes]:
        """Render yellow-highlighted PNG bytes keyed by 1-based page number."""
        ...

    def highlight_chunks(
        self,
        chunks: list[dict[str, Any] | int | list[dict[str, Any]]],
        *,
        dpi: int = 150,
        color: HighlightColor | None = None,
        border_color: HighlightColor | None = None,
        padding_pt: float = 1.5,
        merge_adjacent_lines: bool = False,
        crop_margin_pt: float | None = None,
        save_dir: str | os.PathLike[str] | None = None,
        prefix: str | None = None,
    ) -> list[dict[int, bytes]]:
        """Render yellow-highlighted PNG bytes for multiple chunks from a single PDFium open."""
        ...

    def to_json(
        self,
        max_tokens: int | None = None,
        overlap: int = 0,
        *,
        strategy: str = "structure",
        chunk_size: int | None = None,
        size_unit: str = "tokens",
        min_chunk_size: int = 0,
        keep_tables_atomic: bool = True,
        keep_figures_atomic: bool = True,
        include_heading_path: bool = True,
        prepend_heading_path: bool = False,
        separators: list[str] | None = None,
        pages_per_chunk: int = 1,
        page_overlap: int = 0,
        spatial_gap_pt: float = 24.0,
        column_jump_pt: float = 80.0,
        parent_size: int = 1024,
        parent_overlap: int = 128,
        child_size: int = 256,
        child_overlap: int = 32,
        similarity_threshold: float | None = None,
        similarity_percentile: float | None = None,
        buffer_size: int = 1,
        lexical_fallback: bool = False,
        embedding_base_url: str | None = None,
        embedding_api_key: str | None = None,
        embedding_model: str | None = None,
        embed_fn: EmbedFn | None = None,
    ) -> str:
        """Serialize pages, page_sizes, metrics, structured blocks, and RAG chunks to JSON."""
        ...

def highlight_pdf(
    source: str | os.PathLike[str] | bytes,
    highlights: dict[str, Any] | list[dict[str, Any]],
    *,
    dpi: int = 150,
    color: HighlightColor | None = None,
    border_color: HighlightColor | None = None,
    padding_pt: float = 1.5,
    merge_adjacent_lines: bool = False,
    crop_margin_pt: float | None = None,
    save_dir: str | os.PathLike[str] | None = None,
    prefix: str | None = None,
) -> dict[int, bytes]:
    """Render yellow-highlighted PNG bytes for a PDF path or raw bytes."""
    ...

def parse(
    input: str | os.PathLike[str],
    output: str | os.PathLike[str] | None = None,
    output_dir: str | os.PathLike[str] | None = None,
    workers: int | None = None,
    resolution: int | None = None,
    model: str | None = None,
    api_key: str | None = None,
    image_summary: bool = True,
    llm_concurrency: int | None = None,
    base_url: str | None = None,
    plain: bool = False,
    write_files: bool = True,
    include_blocks: bool = True,
) -> ParseResult:
    """Parse a PDF into Markdown.

    Mirrors the ``pdf4rag`` CLI's behaviour and defaults.

    The LLM (scanned-page OCR fallback, figure summaries) is any
    OpenAI-compatible Chat Completions API. It is used only when ``base_url``,
    ``api_key`` and ``model`` all resolve; each falls back to its environment
    variables, and ``PDF_NO_LLM=1`` switches it off regardless.

    :param input: Path to the PDF.
    :param output: Exact path for the Markdown. Overrides only the Markdown
        location; figure crops still land next to the *input*.
    :param output_dir: Put the Markdown **and** ``extracted_assets/`` here. Prefer
        this over ``output`` -- figure links are relative, so the two only resolve
        while they sit side by side.
    :param workers: Worker subprocesses. Defaults to the CPU count. PDFium is not
        thread-safe, so parallelism is by process.
    :param resolution: Render DPI for figure crops. Defaults to 300.
    :param model: Vision model id. Falls back to ``LLM_MODEL``.
    :param api_key: API key. Falls back to ``LLM_API_KEY``, then
        ``OPENAI_API_KEY``. A keyless local server takes any dummy value.
    :param image_summary: Summarize extracted figures via the LLM. When ``False``
        figures are still cropped and saved, just not summarized.
    :param llm_concurrency: LLM requests in flight across the whole document,
        split between concurrently running workers. Defaults to 8.
    :param base_url: API base, e.g. ``https://api.openai.com/v1`` (the part
        before ``/chat/completions``). Falls back to ``LLM_BASE_URL``, then
        ``OPENAI_BASE_URL``.
    :param plain: Emit document content only (no page markers or figure crops).
    :param write_files: Persist Markdown and cropped figure PNGs to disk. When
        ``False``, no directories or asset files are created.
    :param include_blocks: Populate ``result.blocks`` with structured elements.
    :raises FileNotFoundError: ``input`` does not exist.
    :raises ValueError: ``input`` is not a regular file, or ``resolution`` or
        ``llm_concurrency`` is 0.
    :raises RuntimeError: The document as a whole could not be parsed: no
        working libpdfium, an unreadable PDF, zero pages, an output location that
        cannot be written, or worker processes that cannot start. A page that
        fails does *not* raise; it is counted in ``failures`` and its entry in
        ``pages`` explains why.
    """
    ...

def parse_bytes(
    data: bytes,
    name: str = "document.pdf",
    output: str | os.PathLike[str] | None = None,
    output_dir: str | os.PathLike[str] | None = None,
    workers: int | None = None,
    resolution: int | None = None,
    model: str | None = None,
    api_key: str | None = None,
    image_summary: bool = True,
    llm_concurrency: int | None = None,
    base_url: str | None = None,
    plain: bool = False,
    write_files: bool = False,
    include_blocks: bool = True,
) -> ParseResult:
    """Parse an in-memory PDF byte buffer into Markdown, blocks, and RAG chunks.

    Accepts the same tuning, LLM, and output options as :func:`parse`, except
    ``write_files`` defaults to ``False`` for zero-disk parsing.

    :param data: Raw PDF file bytes.
    :param name: Virtual filename used to derive the document stem and page IDs.
    :raises ValueError: ``resolution`` or ``llm_concurrency`` is 0.
    :raises RuntimeError: PDFium could not bind, decode ``data``, or run workers.
    """
    ...

def parse_batch(
    inputs: list[str | os.PathLike[str]],
    output_dir: str | os.PathLike[str] | None = None,
    workers: int | None = None,
    resolution: int | None = None,
    model: str | None = None,
    api_key: str | None = None,
    image_summary: bool = True,
    llm_concurrency: int | None = None,
    base_url: str | None = None,
    plain: bool = False,
    write_files: bool = True,
    include_blocks: bool = True,
) -> list[ParseResult]:
    """Parse multiple PDFs while reusing a single PDFium binding or worker pool.

    Validates all input paths before creating output directories. Accepts the
    same tuning, LLM, and output options as :func:`parse`.

    :param inputs: Ordered sequence of PDF paths to parse.
    :raises FileNotFoundError: Any input path does not exist.
    :raises ValueError: Any input is not a regular file, or ``resolution`` /
        ``llm_concurrency`` is 0.
    :raises RuntimeError: Document-level failure on any input or worker pool.
    """
    ...
