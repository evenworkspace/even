# AI / ML Connector Coverage

**33 new connectors added** across 5 batches.

## Added (verified, 33)

### OpenAI-Compatible LLM Providers (12)
| Connector | Base URL | Auth | Key Source |
|-----------|----------|------|------------|
| deepinfra | `https://api.deepinfra.com/v1/openai` | Bearer | deepinfra.com/dash/api_keys |
| hyperbolic | `https://api.hyperbolic.xyz/v1` | Bearer | app.hyperbolic.ai |
| cerebras | `https://api.cerebras.ai/v1` | Bearer | cloud.cerebras.ai |
| octoai | `https://text.octoai.run/v1` | Bearer | octo.ai/account/api-keys |
| anyscale | `https://api.endpoints.anyscale.com/v1` | Bearer | console.anyscale.com |
| novita | `https://api.novita.ai/v3/openai` | Bearer | novita.ai/settings/key-management |
| sambanova | `https://api.sambanova.ai/v1` | Bearer | cloud.sambanova.ai |
| nomic | `https://api-atlas.nomic.ai/v1` | Bearer | atlas.nomic.ai |
| mixedbread | `https://api.mixedbread.com` | Bearer | mixedbread.ai/dashboard |
| baseten | `https://inference.baseten.co/v1` | Bearer | app.baseten.co/settings/api-keys |
| writer | `https://api.writer.com/v1` | Bearer | app.writer.com |
| nvidia-nim | `https://integrate.api.nvidia.com` | Bearer | build.nvidia.com |

### Custom LLM / Chat Providers (2)
| Connector | Base URL | Auth | Notes |
|-----------|----------|------|-------|
| ai21 | `https://api.ai21.com/studio/v1` | Bearer | Jamba models |
| aleph-alpha | `https://api.aleph-alpha.com` | Bearer | Luminous models |

### Image Generation (4)
| Connector | Base URL | Auth | Notes |
|-----------|----------|------|-------|
| ideogram | `https://api.ideogram.ai` | Bearer | Text-to-image, upscaling |
| leonardo-ai | `https://cloud.leonardo.ai/api/rest/v1` | Bearer | Generations, upscaling, platform models |
| getimg-ai | `https://api.getimg.ai` | Bearer | Image + video generation, 29+ models |
| clarifai | `https://api.clarifai.com` | Key header | Vision, NLP, model predictions |

### Video Generation (2)
| Connector | Base URL | Auth | Notes |
|-----------|----------|------|-------|
| luma | `https://api.lumalabs.ai/dream-machine/v1` | Bearer | Dream Machine, Ray models |
| runwayml | `https://api.runwayml.com/v1` | Bearer | Gen models |

### Text-to-Speech / Voice (6)
| Connector | Base URL | Auth | Notes |
|-----------|----------|------|-------|
| cartesia | `https://api.cartesia.ai/v1` | X-API-Key header | Sonic TTS model |
| playht | `https://api.play.ht/v2` | Multi (Bearer + X-User-ID) | TTS, voice cloning |
| speechify | `https://api.sws.speechify.com/v1` | Bearer | TTS |
| murf | `https://api.murf.ai/v1` | api-key header | TTS, dubbing |
| resemble-ai | `https://app.resemble.ai/api/v2` | Bearer | Voice cloning, TTS |
| nlpcloud | `https://api.nlpcloud.io/v1` | Token header | NLP (NER, classification, sentiment, summarization) |

### Speech-to-Text (3)
| Connector | Base URL | Auth | Notes |
|-----------|----------|------|-------|
| rev-ai | `https://api.rev.ai/speechtotext/v1` | Bearer | Async transcription jobs |
| gladia | `https://api.gladia.io/v1` | x-gladia-key header | Audio transcription, diarization |

### AI Detection / Text Analysis (4)
| Connector | Base URL | Auth | Notes |
|-----------|----------|------|-------|
| gptzero | `https://api.gptzero.me/v2` | x-api-key header | AI-generated text detection |
| originality-ai | `https://api.originality.ai/api/v3` | X-OAI-API-KEY header | AI detection, URL scanning |
| sapling | `https://api.sapling.ai/api/v1` | Query param (key) | Grammar check, autocomplete |
| languagetool | `https://api.languagetool.org/v2` | Query param (apiKey) | Grammar, spelling, style check |

### Edge / Platform (1)
| Connector | Base URL | Auth | Notes |
|-----------|----------|------|-------|
| cloudflare-workers-ai | `https://api.cloudflare.com/client/v4` | Bearer | Workers AI inference, requires account_id |

## Skipped (with reasons)

| Candidate | Reason |
|-----------|--------|
| lepton | Per-workspace URL (``https://<workspace>.lepton.run``) not suitable for generic connector |
| runpod | Per-endpoint URL (``https://api.runpod.ai/v2/{endpoint_id}``) requires deployment-specific paths |
| modal | Complex token-pair auth (MODAL_TOKEN_ID + MODAL_TOKEN_SECRET), not a simple key header |
| suno | No official documented REST API verified; all results were third-party wrappers |
| copyleaks | Multi-step auth (login endpoint first, then bearer token), too complex for simple key connector |
| symbl | Multi-step auth (JWT token generation from appId + appSecret), not a simple key |
| lilt | Complex auth (HTTP Basic with API key as both username+password) |
| speechmatics | Multi-region URL (``https://{region}.asr.api.speechmatics.com``) hard to make generic |

## Less-Certain Endpoints

These endpoints are based on documentation research but have NOT been tested against live APIs:

- **getimg-ai**: `/v2/models` for listing models (may use different path)
- **cloudflare-workers-ai**: Path includes `{account_id}` which every tool requires; verify tool removed because account_id is needed
- **nlpcloud**: Model-specific paths like `/{model}/entities`; model is in the path, may be unconventional for some users
- **resemble-ai**: Requires `project_uuid` in the synthesis path, which adds friction
- **playht**: Uses `multi` auth (requires both API key and User ID); verified but the dual-credential flow is more complex
