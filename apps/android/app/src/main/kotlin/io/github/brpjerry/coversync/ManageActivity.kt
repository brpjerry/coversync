package io.github.brpjerry.coversync

import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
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
import androidx.lifecycle.lifecycleScope
import io.github.brpjerry.coversync.engine.SyncException
import io.github.brpjerry.coversync.ui.CoversyncTheme
import io.github.brpjerry.coversync.ui.ManageScreen
import kotlinx.coroutines.launch

/** The server's own web UI, for all that the app doesn't do itself: importing, tags, setup. */
class ManageActivity : ComponentActivity() {
    private lateinit var web: WebView
    private var problem by mutableStateOf<String?>(null)
    private var picking: ValueCallback<Array<Uri>>? = null
    private val pick = registerForActivityResult(StartActivityForResult()) { result ->
        val data = result.data
        val several = data?.clipData?.run { List(itemCount) { getItemAt(it).uri } }
        picking?.onReceiveValue((several ?: listOfNotNull(data?.data)).toTypedArray())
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
            if (web.canGoBack()) web.goBack() else finish()
        }
        setContent {
            CoversyncTheme { ManageScreen(web, problem, ::load) }
        }
        load()
    }

    override fun onDestroy() {
        super.onDestroy()
        web.destroy()
    }

    private fun load() {
        val app = application as App
        val pairing = app.store.pairing.value ?: return finish()
        problem = null
        lifecycleScope.launch {
            try {
                web.loadUrl(app.web.address(pairing))
            } catch (e: SyncException) {
                problem = e.message
            }
        }
    }

    private inner class Pages : WebViewClient() {
        /** Links to other sites go to the browser. */
        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
            if (request.url.authority == view.url?.toUri()?.authority) return false
            try {
                startActivity(Intent(Intent.ACTION_VIEW, request.url))
            } catch (_: ActivityNotFoundException) {
                // Nothing on this phone opens it.
            }
            return true
        }

        override fun onReceivedHttpError(view: WebView, request: WebResourceRequest, response: WebResourceResponse) {
            // The proxy's answer when it can't reach the server, or a reverse proxy's.
            if (request.isForMainFrame && response.statusCode in 502..504) problem = "The server doesn't answer."
        }

        override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
            if (request.isForMainFrame) problem = error.description.toString()
        }

        /** Android took the page's memory: without this, it would end the app and a sync with it. */
        override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
            recreate()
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
