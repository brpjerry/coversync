package io.github.brpjerry.coversync

import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.view.ViewGroup
import android.view.ViewGroup.LayoutParams
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.webkit.RenderProcessGoneDetail
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.ComponentActivity
import androidx.activity.addCallback
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.net.toUri
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import io.github.brpjerry.coversync.engine.SyncException
import io.github.brpjerry.coversync.ui.CoversyncTheme
import io.github.brpjerry.coversync.ui.ManageScreen
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch

/** Shown in place of the page once it's fine to leave it. */
private const val LEFT = "about:blank"

/** The server's own web UI, for all that the app doesn't do itself: importing, tags, setup. */
class ManageActivity : ComponentActivity() {
    private lateinit var web: WebView
    private var problem by mutableStateOf<String?>(null)
    private var picking: ValueCallback<Array<Uri>>? = null
    private val pick = registerForActivityResult(StartActivityForResult()) { result ->
        val data = result.data.takeIf { result.resultCode == RESULT_OK }
        val picked = data?.clipData?.run { List(itemCount) { getItemAt(it).uri } } ?: listOf(data?.data)
        // Never a path: the app may read all of them.
        picking?.onReceiveValue(picked.filterNotNull().filter { it.scheme == "content" }.toTypedArray())
        picking = null
    }

    @SuppressLint("SetJavaScriptEnabled") // Only the server's pages are opened here.
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        web = WebView(this).apply {
            // Without a height of its own, the page's 100vh would be 0.
            layoutParams = LayoutParams(MATCH_PARENT, MATCH_PARENT)
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true
            setBackgroundColor(Color.TRANSPARENT) // until the page has its own
            webViewClient = Pages()
            webChromeClient = Pickers()
        }
        onBackPressedDispatcher.addCallback(this) {
            when {
                problem != null -> finish()
                web.canGoBack() -> web.goBack()
                // The page asks first if an upload or import is under way.
                else -> web.loadUrl(LEFT)
            }
        }
        setContent {
            CoversyncTheme { ManageScreen(web, problem, ::load) }
        }
        load()
        val syncer = (application as App).syncer
        lifecycleScope.launch {
            // Changes made here are synced, too.
            repeatOnLifecycle(Lifecycle.State.STARTED) { syncer.follow() }
        }
        lifecycleScope.launch {
            // The app's own screen offers to pair again.
            syncer.check.first { it == Check.Refused }
            finish()
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        (web.parent as? ViewGroup)?.removeView(web)
        web.destroy()
    }

    private fun load() {
        val app = application as App
        val pairing = app.store.pairing.value ?: return finish()
        problem = null
        if (web.url != null) return web.reload()
        lifecycleScope.launch {
            try {
                web.loadUrl(app.web.address(pairing))
            } catch (e: SyncException) {
                problem = (e as? SyncException.Failed)?.reason ?: "Pair this phone again."
            }
        }
    }

    private inner class Pages : WebViewClient() {
        /** Links to other sites go to the browser. */
        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
            if (request.url.authority == view.url?.toUri()?.authority) return false
            if (request.url.scheme != "https" && request.url.scheme != "http") return true
            try {
                startActivity(Intent(Intent.ACTION_VIEW, request.url))
            } catch (_: ActivityNotFoundException) {
                // Nothing on this phone opens it.
            }
            return true
        }

        override fun onPageFinished(view: WebView, url: String) {
            if (url == LEFT) finish()
        }

        override fun onReceivedHttpError(view: WebView, request: WebResourceRequest, response: WebResourceResponse) {
            // The proxy's answer when it can't reach the server, or a reverse proxy's.
            if (request.isForMainFrame && response.statusCode in 502..504) problem = "The server doesn't answer."
        }

        override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
            if (request.isForMainFrame) problem = error.description.toString()
        }

        /** Mostly Android taking the page's memory: without this, it would end the app and a sync with it. */
        override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
            if (detail.didCrash()) finish() else recreate()
            return true
        }
    }

    private inner class Pickers : WebChromeClient() {
        override fun onShowFileChooser(
            view: WebView,
            chosen: ValueCallback<Array<Uri>>,
            params: FileChooserParams,
        ): Boolean {
            picking?.onReceiveValue(null)
            picking = chosen
            try {
                pick.launch(params.createIntent())
            } catch (_: ActivityNotFoundException) {
                picking = null
                return false
            }
            return true
        }
    }
}
