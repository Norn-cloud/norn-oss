# Optional live decision adapter

Run from this directory with Bun. The laws in `laws.test.ts` check the gateway offline. The live commands each make three authenticated inference requests with fixed synthetic inputs. They require a configured account and may incur usage charges. The media exercise needs FFmpeg with flite, drawtext, PNG and libx264.

```sh
bun gateway-demo.ts --live
bun gateway-demo.ts --live --media
```

Set `CLOUDFLARE_ACCOUNT_ID` and a scoped `CLOUDFLARE_API_TOKEN` with Workers AI access in the server environment. Set `CF_AIG_GATEWAY_ID` to an existing gateway. If omitted, the first live request can create the authenticated `default` gateway. For an existing local key environment only, `NORN_GATEWAY_AUTH=local-key` selects `CLOUDFLARE_EMAIL` and `CLOUDFLARE_API_KEY` explicitly. Keep credentials outside the client and source tree.

Pass `configuredGateway()` or `gateway({accountId,gatewayId,token})` as the inference function to `classify`. Authorize the observation, choices and exact content for external processing before giving a grant. Change its revision when the policy, approved projection or model changes. The model alias can change upstream. The grant revision is local and does not pin provider weights.

The adapter pins the HTTPS endpoint and model, rejects redirects, requests no caching or logging for each call and checks for a gateway request ID. It rejects a cache hit. Only answers reach the classifier. Account-level settings are unchanged by the adapter. See the [REST API](https://developers.cloudflare.com/ai-gateway/usage/rest-api/) and [gateway defaults](https://developers.cloudflare.com/ai-gateway/configuration/manage-gateway/).

A null choice indicates abstention. The reason distinguishes an explicit other choice, close scores and a weak leading score. Elapsed time spans the classification call and local access recheck. Media generation runs before timing. The direct media examples classify original bytes without OCR or transcription. Entity matching requires separate anchored evidence. No model decision selects an entity or executes an action.
