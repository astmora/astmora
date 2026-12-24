package ai.astmora.workbench

import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private enum class AndroidAuthTab {
    EMAIL_CODE,
    PASSWORD,
    REGISTER,
}

@Composable
fun AuthenticatedWorkbenchHost(
    context: Context,
    content: @Composable () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val authRevision by AccountAuthEvents.revision.collectAsState()
    var checking by remember { mutableStateOf(true) }
    var authStatus by remember { mutableStateOf<AccountAuthStatusData?>(null) }
    var localBaseUrl by remember { mutableStateOf("") }

    LaunchedEffect(authRevision) {
        checking = true
        var resolved: AccountAuthStatusData? = null
        for (attempt in 0 until 8) {
            val base = LocalMeshClient.resolveLocalBaseUrl(context)
            localBaseUrl = base
            val res = LocalMeshClient.fetchAuthStatus(base)
            if (res.isSuccess) {
                resolved = res.getOrNull()
                break
            }
            delay(450)
        }
        authStatus = resolved ?: AccountAuthStatusData(
            requireAuth = true,
            authenticated = false,
            hubUrl = DEFAULT_OFFICIAL_HUB_URL,
            defaultHubUrl = DEFAULT_OFFICIAL_HUB_URL,
        )
        checking = false
    }

    when {
        checking -> {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(colors.background),
                contentAlignment = Alignment.Center,
            ) {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(28.dp),
                        color = colors.brand,
                        strokeWidth = 2.5.dp,
                    )
                    Text(
                        text = "正在检查账号登录状态…",
                        fontSize = 13.sp,
                        color = colors.mutedForeground,
                    )
                }
            }
        }
        authStatus?.requireAuth == true && authStatus?.authenticated != true -> {
            AndroidAuthGateScreen(
                context = context,
                localBaseUrl = localBaseUrl,
                initialHubUrl = authStatus?.hubUrl?.ifBlank { DEFAULT_OFFICIAL_HUB_URL }
                    ?: DEFAULT_OFFICIAL_HUB_URL,
                onAuthenticated = {
                    AccountAuthEvents.notifyChanged()
                },
            )
        }
        else -> {
            content()
        }
    }
}

@Composable
private fun AndroidAuthGateScreen(
    context: Context,
    localBaseUrl: String,
    initialHubUrl: String,
    onAuthenticated: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val scrollState = rememberScrollState()

    var tab by remember { mutableStateOf(AndroidAuthTab.EMAIL_CODE) }
    var hubUrl by remember { mutableStateOf(initialHubUrl.ifBlank { DEFAULT_OFFICIAL_HUB_URL }) }
    var serverConfigOpen by remember { mutableStateOf(false) }
    var providers by remember { mutableStateOf<AuthProvidersData?>(null) }

    // Email OTP
    var otpEmail by remember { mutableStateOf("") }
    var otpCode by remember { mutableStateOf("") }
    var otpCooldown by remember { mutableIntStateOf(0) }
    var sendingOtp by remember { mutableStateOf(false) }

    // Password
    var loginIdent by remember { mutableStateOf("") }
    var loginPassword by remember { mutableStateOf("") }

    // Register
    var regEmail by remember { mutableStateOf("") }
    var regCode by remember { mutableStateOf("") }
    var regHandle by remember { mutableStateOf("") }
    var regPassword by remember { mutableStateOf("") }
    var regConfirm by remember { mutableStateOf("") }
    var regCooldown by remember { mutableIntStateOf(0) }
    var sendingRegCode by remember { mutableStateOf(false) }

    // OAuth
    var pendingOAuth by remember { mutableStateOf<OAuthStartData?>(null) }
    var oauthStarting by remember { mutableStateOf("") }

    var submitting by remember { mutableStateOf(false) }
    var errorMsg by remember { mutableStateOf("") }
    var noticeMsg by remember { mutableStateOf("") }

    LaunchedEffect(hubUrl, localBaseUrl) {
        val base = localBaseUrl.ifBlank { LocalMeshClient.resolveLocalBaseUrl(context) }
        LocalMeshClient.fetchAuthProviders(base, hubUrl).onSuccess {
            providers = it
        }
    }

    LaunchedEffect(otpCooldown > 0, regCooldown > 0) {
        while (otpCooldown > 0 || regCooldown > 0) {
            delay(1000)
            if (otpCooldown > 0) otpCooldown -= 1
            if (regCooldown > 0) regCooldown -= 1
        }
    }

    LaunchedEffect(pendingOAuth) {
        val active = pendingOAuth ?: return@LaunchedEffect
        val base = localBaseUrl.ifBlank { LocalMeshClient.resolveLocalBaseUrl(context) }
        while (pendingOAuth?.pollId == active.pollId) {
            delay(1500)
            val polled = LocalMeshClient.pollOAuth(
                baseUrl = base,
                pollId = active.pollId,
                pollSecret = active.pollSecret,
                hubUrl = active.hubUrl,
            )
            if (polled.isSuccess) {
                val data = polled.getOrThrow()
                when (data.status) {
                    "completed" -> {
                        pendingOAuth = null
                        noticeMsg = "登录成功，正在进入 Astmora…"
                        onAuthenticated()
                        return@LaunchedEffect
                    }
                    "failed", "expired" -> {
                        pendingOAuth = null
                        errorMsg = data.error.ifBlank { "第三方登录未完成或已过期，请重试" }
                        return@LaunchedEffect
                    }
                }
            } else {
                pendingOAuth = null
                errorMsg = polled.exceptionOrNull()?.message ?: "查询登录状态失败"
                return@LaunchedEffect
            }
        }
    }

    fun openBrowser(url: String) {
        runCatching {
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(intent)
        }.onFailure {
            errorMsg = "无法打开系统浏览器：${it.message}"
        }
    }

    fun sendCode(purpose: String) {
        val targetEmail = if (purpose == "register") regEmail.trim() else otpEmail.trim()
        if (targetEmail.isBlank() || !targetEmail.contains("@")) {
            errorMsg = "请输入有效的邮箱地址"
            return
        }
        errorMsg = ""
        noticeMsg = ""
        if (purpose == "register") sendingRegCode = true else sendingOtp = true
        scope.launch {
            val base = localBaseUrl.ifBlank { LocalMeshClient.resolveLocalBaseUrl(context) }
            val res = LocalMeshClient.sendEmailCode(base, targetEmail, purpose, hubUrl)
            if (purpose == "register") sendingRegCode = false else sendingOtp = false
            res.onSuccess { resp ->
                val cd = resp.cooldownSecs.toInt().coerceAtLeast(15)
                if (purpose == "register") {
                    regCooldown = cd
                    if (resp.debugCode.isNotBlank()) regCode = resp.debugCode
                } else {
                    otpCooldown = cd
                    if (resp.debugCode.isNotBlank()) otpCode = resp.debugCode
                }
                noticeMsg = if (resp.debugCode.isNotBlank()) {
                    "开发调试验证码：${resp.debugCode}（已自动填入）"
                } else {
                    "验证码已发送至 $targetEmail，请在 10 分钟内查收邮件。"
                }
            }.onFailure {
                errorMsg = it.message ?: "发送验证码失败"
            }
        }
    }

    fun startOAuthFlow(provider: String) {
        oauthStarting = provider
        errorMsg = ""
        noticeMsg = ""
        scope.launch {
            val base = localBaseUrl.ifBlank { LocalMeshClient.resolveLocalBaseUrl(context) }
            val res = LocalMeshClient.startOAuth(base, provider, hubUrl)
            oauthStarting = ""
            res.onSuccess { started ->
                pendingOAuth = started
                openBrowser(started.authUrl)
            }.onFailure {
                errorMsg = it.message ?: "发起第三方登录失败"
            }
        }
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background)
            .statusBarsPadding()
            .navigationBarsPadding()
            .imePadding()
            .verticalScroll(scrollState)
            .padding(horizontal = 20.dp, vertical = 28.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        // Brand Header
        Box(
            modifier = Modifier
                .size(52.dp)
                .clip(RoundedCornerShape(16.dp))
                .background(colors.brand.copy(alpha = 0.14f))
                .border(1.dp, colors.brand.copy(alpha = 0.30f), RoundedCornerShape(16.dp)),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = "A",
                fontSize = 24.sp,
                fontWeight = FontWeight.Bold,
                color = colors.brand,
            )
        }
        Spacer(modifier = Modifier.height(14.dp))
        Text(
            text = "登录 Astmora 账号",
            fontSize = 21.sp,
            fontWeight = FontWeight.SemiBold,
            color = colors.foreground,
        )
        Spacer(modifier = Modifier.height(6.dp))
        Text(
            text = "登录后即可使用软件，并自动接入你的多设备加密组网",
            fontSize = 12.sp,
            color = colors.mutedForeground,
            textAlign = TextAlign.Center,
        )
        Spacer(modifier = Modifier.height(22.dp))

        // Main Card
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(18.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(18.dp))
                .padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            val activeOAuth = pendingOAuth
            if (activeOAuth != null) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = 12.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(28.dp),
                        color = colors.brand,
                        strokeWidth = 2.5.dp,
                    )
                    Text(
                        text = "正在等待 ${if (activeOAuth.provider == "google") "Google" else "GitHub"} 浏览器授权…",
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = colors.foreground,
                        textAlign = TextAlign.Center,
                    )
                    Text(
                        text = "在浏览器完成授权后返回本 App，将自动完成登录。",
                        fontSize = 12.sp,
                        color = colors.mutedForeground,
                        textAlign = TextAlign.Center,
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        Box(
                            modifier = Modifier
                                .clip(RoundedCornerShape(10.dp))
                                .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                                .clickable { openBrowser(activeOAuth.authUrl) }
                                .padding(horizontal = 14.dp, vertical = 8.dp),
                        ) {
                            Text("重新打开浏览器", fontSize = 12.sp, color = colors.foreground)
                        }
                        Box(
                            modifier = Modifier
                                .clip(RoundedCornerShape(10.dp))
                                .clickable { pendingOAuth = null }
                                .padding(horizontal = 14.dp, vertical = 8.dp),
                        ) {
                            Text("取消", fontSize = 12.sp, color = colors.mutedForeground)
                        }
                    }
                }
            } else {
                // Tab selector
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .background(colors.muted.copy(alpha = 0.6f))
                        .padding(3.dp),
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    listOf(
                        AndroidAuthTab.EMAIL_CODE to "邮箱验证码",
                        AndroidAuthTab.PASSWORD to "密码登录",
                        AndroidAuthTab.REGISTER to "注册账号",
                    ).forEach { (item, label) ->
                        val active = tab == item
                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .clip(RoundedCornerShape(9.dp))
                                .background(if (active) colors.background else Color.Transparent)
                                .clickable {
                                    tab = item
                                    errorMsg = ""
                                }
                                .padding(vertical = 8.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = label,
                                fontSize = 12.sp,
                                fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
                                color = if (active) colors.foreground else colors.mutedForeground,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }

                when (tab) {
                    AndroidAuthTab.EMAIL_CODE -> {
                        AuthInputField(
                            value = otpEmail,
                            onValueChange = { otpEmail = it },
                            placeholder = "邮箱地址（name@example.com）",
                        )
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            AuthInputField(
                                value = otpCode,
                                onValueChange = { next -> otpCode = next.filter(Char::isDigit).take(6) },
                                placeholder = "6 位验证码",
                                mono = true,
                                modifier = Modifier.weight(1f),
                            )
                            val canSend = !sendingOtp && otpCooldown == 0 && otpEmail.isNotBlank()
                            Box(
                                modifier = Modifier
                                    .height(42.dp)
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(colors.muted)
                                    .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                                    .clickable(enabled = canSend) { sendCode("login") }
                                    .padding(horizontal = 12.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text(
                                    text = when {
                                        sendingOtp -> "发送中…"
                                        otpCooldown > 0 -> "${otpCooldown}s"
                                        else -> "获取验证码"
                                    },
                                    fontSize = 12.sp,
                                    fontWeight = FontWeight.Medium,
                                    color = if (canSend) colors.foreground else colors.mutedForeground,
                                )
                            }
                        }
                        AuthPrimaryButton(
                            label = if (submitting) "正在登录…" else "验证并登录（未注册自动建号）",
                            enabled = !submitting && otpEmail.isNotBlank() && otpCode.length == 6,
                        ) {
                            submitting = true
                            errorMsg = ""
                            noticeMsg = ""
                            scope.launch {
                                val base = localBaseUrl.ifBlank { LocalMeshClient.resolveLocalBaseUrl(context) }
                                val res = LocalMeshClient.loginWithEmailCode(base, otpEmail, otpCode, hubUrl)
                                submitting = false
                                res.onSuccess { onAuthenticated() }
                                    .onFailure { errorMsg = it.message ?: "邮箱验证码登录失败" }
                            }
                        }
                    }

                    AndroidAuthTab.PASSWORD -> {
                        AuthInputField(
                            value = loginIdent,
                            onValueChange = { loginIdent = it },
                            placeholder = "邮箱或用户名",
                        )
                        AuthInputField(
                            value = loginPassword,
                            onValueChange = { loginPassword = it },
                            placeholder = "密码（至少 6 位）",
                            password = true,
                        )
                        AuthPrimaryButton(
                            label = if (submitting) "正在登录…" else "登录",
                            enabled = !submitting && loginIdent.isNotBlank() && loginPassword.length >= 6,
                        ) {
                            submitting = true
                            errorMsg = ""
                            noticeMsg = ""
                            scope.launch {
                                val base = localBaseUrl.ifBlank { LocalMeshClient.resolveLocalBaseUrl(context) }
                                val res = LocalMeshClient.authAccount(
                                    baseUrl = base,
                                    register = false,
                                    handle = loginIdent,
                                    password = loginPassword,
                                    hubUrl = hubUrl,
                                )
                                submitting = false
                                res.onSuccess { onAuthenticated() }
                                    .onFailure { errorMsg = it.message ?: "登录失败" }
                            }
                        }
                    }

                    AndroidAuthTab.REGISTER -> {
                        AuthInputField(
                            value = regEmail,
                            onValueChange = { regEmail = it },
                            placeholder = "注册邮箱（name@example.com）",
                        )
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            AuthInputField(
                                value = regCode,
                                onValueChange = { next -> regCode = next.filter(Char::isDigit).take(6) },
                                placeholder = "6 位邮箱验证码",
                                mono = true,
                                modifier = Modifier.weight(1f),
                            )
                            val canSend = !sendingRegCode && regCooldown == 0 && regEmail.isNotBlank()
                            Box(
                                modifier = Modifier
                                    .height(42.dp)
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(colors.muted)
                                    .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                                    .clickable(enabled = canSend) { sendCode("register") }
                                    .padding(horizontal = 12.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text(
                                    text = when {
                                        sendingRegCode -> "发送中…"
                                        regCooldown > 0 -> "${regCooldown}s"
                                        else -> "发送验证码"
                                    },
                                    fontSize = 12.sp,
                                    fontWeight = FontWeight.Medium,
                                    color = if (canSend) colors.foreground else colors.mutedForeground,
                                )
                            }
                        }
                        AuthInputField(
                            value = regHandle,
                            onValueChange = { regHandle = it },
                            placeholder = "用户名（可选，留空自动生成）",
                        )
                        AuthInputField(
                            value = regPassword,
                            onValueChange = { regPassword = it },
                            placeholder = "设置密码（至少 6 位）",
                            password = true,
                        )
                        AuthInputField(
                            value = regConfirm,
                            onValueChange = { regConfirm = it },
                            placeholder = "确认密码",
                            password = true,
                        )
                        AuthPrimaryButton(
                            label = if (submitting) "正在注册…" else "完成注册并登录",
                            enabled = !submitting && regEmail.isNotBlank() && regCode.length == 6 && regPassword.length >= 6,
                        ) {
                            if (regPassword != regConfirm) {
                                errorMsg = "两次输入的密码不一致"
                                return@AuthPrimaryButton
                            }
                            submitting = true
                            errorMsg = ""
                            noticeMsg = ""
                            scope.launch {
                                val base = localBaseUrl.ifBlank { LocalMeshClient.resolveLocalBaseUrl(context) }
                                val res = LocalMeshClient.registerWithEmail(
                                    baseUrl = base,
                                    email = regEmail,
                                    code = regCode,
                                    handle = regHandle,
                                    password = regPassword,
                                    hubUrl = hubUrl,
                                )
                                submitting = false
                                res.onSuccess { onAuthenticated() }
                                    .onFailure { errorMsg = it.message ?: "注册失败" }
                            }
                        }
                    }
                }

                if (errorMsg.isNotBlank()) {
                    Text(
                        text = errorMsg,
                        fontSize = 12.sp,
                        color = colors.destructive,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.destructive.copy(alpha = 0.10f))
                            .padding(horizontal = 12.dp, vertical = 8.dp),
                    )
                }

                if (noticeMsg.isNotBlank()) {
                    Text(
                        text = noticeMsg,
                        fontSize = 12.sp,
                        color = colors.statusOnline,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.statusOnline.copy(alpha = 0.10f))
                            .padding(horizontal = 12.dp, vertical = 8.dp),
                    )
                }

                // Divider
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = 2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Box(modifier = Modifier.weight(1f).height(1.dp).background(colors.border))
                    Text("或使用第三方账号", fontSize = 11.sp, color = colors.mutedForeground)
                    Box(modifier = Modifier.weight(1f).height(1.dp).background(colors.border))
                }

                // Google & GitHub buttons
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .weight(1f)
                            .height(42.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.background)
                            .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                            .clickable(enabled = oauthStarting.isEmpty() && !submitting) {
                                startOAuthFlow("google")
                            },
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = if (oauthStarting == "google") "打开中…" else "Google 登录",
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Medium,
                            color = colors.foreground,
                        )
                    }
                    Box(
                        modifier = Modifier
                            .weight(1f)
                            .height(42.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.background)
                            .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                            .clickable(enabled = oauthStarting.isEmpty() && !submitting) {
                                startOAuthFlow("github")
                            },
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = if (oauthStarting == "github") "打开中…" else "GitHub 登录",
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Medium,
                            color = colors.foreground,
                        )
                    }
                }
            }
        }

        Spacer(modifier = Modifier.height(14.dp))

        // Collapsible Hub server config
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(12.dp))
                .background(colors.card.copy(alpha = 0.7f))
                .border(1.dp, colors.border.copy(alpha = 0.7f), RoundedCornerShape(12.dp))
                .padding(horizontal = 14.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable { serverConfigOpen = !serverConfigOpen },
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    val dotColor = when {
                        providers == null -> colors.mutedForeground
                        providers?.reachable == true -> colors.statusOnline
                        else -> colors.statusWarning
                    }
                    Box(
                        modifier = Modifier
                            .size(7.dp)
                            .clip(CircleShape)
                            .background(dotColor),
                    )
                    Text(
                        text = "认证服务器：$hubUrl",
                        fontSize = 11.sp,
                        color = colors.mutedForeground,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Text(
                    text = if (serverConfigOpen) "收起" else "修改",
                    fontSize = 11.sp,
                    color = colors.brand,
                )
            }
            if (serverConfigOpen) {
                AuthInputField(
                    value = hubUrl,
                    onValueChange = { hubUrl = it },
                    placeholder = DEFAULT_OFFICIAL_HUB_URL,
                    mono = true,
                )
            }
        }
    }
}

@Composable
private fun AuthInputField(
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
    password: Boolean = false,
    mono: Boolean = false,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    Box(
        modifier = modifier
            .fillMaxWidth()
            .height(42.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(colors.background)
            .border(1.dp, colors.border, RoundedCornerShape(10.dp))
            .padding(horizontal = 12.dp),
        contentAlignment = Alignment.CenterStart,
    ) {
        if (value.isEmpty()) {
            Text(
                text = placeholder,
                fontSize = 13.sp,
                color = colors.mutedForeground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            singleLine = true,
            visualTransformation = if (password) PasswordVisualTransformation() else VisualTransformation.None,
            cursorBrush = SolidColor(colors.brand),
            textStyle = TextStyle(
                color = colors.foreground,
                fontSize = 13.sp,
                fontFamily = if (mono) FontFamily.Monospace else FontFamily.Default,
            ),
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

@Composable
private fun AuthPrimaryButton(
    label: String,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .height(42.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(if (enabled) colors.brand else colors.brand.copy(alpha = 0.45f))
            .clickable(enabled = enabled, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            fontSize = 13.sp,
            fontWeight = FontWeight.SemiBold,
            color = colors.onBrand,
        )
    }
}
