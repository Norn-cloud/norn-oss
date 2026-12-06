import { Router } from "@effect/ui"
import { BrowserHost, BrowserRouter } from "@effect/ui/html"
import { Effect, Layer } from "effect"
import { FetchHttpClient, HttpClient, HttpClientRequest } from "effect/http"

import "../index.css"
import { NornHost, localGenerationHeaders } from "#services/NornHost"
import { App } from "./App.ts"
import { AppRoute } from "./routes.ts"

const root = document.getElementById("root")

const http = Layer.effect(HttpClient.HttpClient, Effect.map(HttpClient.HttpClient, HttpClient.mapRequest((request) =>
  request.method === "GET" || request.method === "HEAD" || !request.url.startsWith("/api/")
    ? request
    : HttpClientRequest.setHeaders(request, localGenerationHeaders()),
))).pipe(Layer.provide(FetchHttpClient.layer))

if (root !== null) {
  BrowserHost.mount(App, Router.props(AppRoute), root).pipe(
    Layer.provide([BrowserRouter.layer({ routes: AppRoute }), http, NornHost.layerBrowser]),
    Layer.launch,
    Effect.runFork,
  )
}
