"""Optional ecosystem integrations for ``pdf4rag``.

Built-in integrations (all optional, zero mandatory runtime dependencies):
  - LangChain (``Pdf4RagLoader``)
  - LangGraph (``get_pdf4rag_tools``, ``make_pdf_ingest_node``, ``make_citation_highlight_node``)
  - LlamaIndex (``Pdf4RagReader``)
  - Haystack 2.x (``Pdf4RagConverter``)
  - CrewAI (``get_crewai_tools``, ``Pdf4Rag*Tool``)
  - PydanticAI (``get_pydantic_ai_tools``)
  - OpenAI Agents SDK (``get_openai_agent_tools``)
  - Google ADK (``get_adk_tools``)
  - Vector DB payload helpers (``to_chroma_records``, ``to_qdrant_points``, ``to_pinecone_records``)
"""

from .adk import get_adk_tools
from .crewai import (
    Pdf4RagChunkTool,
    Pdf4RagHighlightTool,
    Pdf4RagInspectTool,
    Pdf4RagParseTool,
    Pdf4RagTablesTool,
    get_crewai_tools,
)
from .haystack import Pdf4RagConverter
from .langchain import Pdf4RagLoader
from .langgraph import (
    get_pdf4rag_tools,
    make_citation_highlight_node,
    make_pdf_ingest_node,
)
from .llamaindex import Pdf4RagReader
from .openai_agents import get_openai_agent_tools
from .pydantic_ai import get_pydantic_ai_tools
from .vectordb import to_chroma_records, to_pinecone_records, to_qdrant_points

__all__ = [
    "Pdf4RagChunkTool",
    "Pdf4RagConverter",
    "Pdf4RagHighlightTool",
    "Pdf4RagInspectTool",
    "Pdf4RagLoader",
    "Pdf4RagParseTool",
    "Pdf4RagReader",
    "Pdf4RagTablesTool",
    "get_adk_tools",
    "get_crewai_tools",
    "get_openai_agent_tools",
    "get_pdf4rag_tools",
    "get_pydantic_ai_tools",
    "make_citation_highlight_node",
    "make_pdf_ingest_node",
    "to_chroma_records",
    "to_pinecone_records",
    "to_qdrant_points",
]
