import QtMultimedia
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

/// 视频预览工具：MediaPlayer + VideoOutput + 播放控制条，自包含。
///
/// 为什么是独立组件而不是写进 PreviewPanel：预览面板正在被改成"工具栈"（分段布局由另一位
/// 同事负责），视频只需要一个能塞进任意容器的东西。面板侧接入就一行：
///
///     VideoPreviewTool { currentPath: <当前视频绝对路径> }
///
/// 播放/暂停、进度 seek、时间、静音/音量、失败降级全在这里，面板不用知道细节。
///
/// 两条硬规则：
/// - **一个面板里只放一个**：MediaPlayer 是这里独占的，"同一时间只允许一个视频在播"
///   于是是结构决定的，不需要全局协调；
/// - **不可见就停**：组件隐藏（分段被折叠/切走）或 currentPath 变空时一律 pause()，
///   预览面板常驻侧栏，不暂停就会出现"切走了还在后台出声"。
///
/// 失败（没有解码器 / 文件损坏）时退回 ffmpeg 首帧 + 一句人话，不留黑块。
Item {
    id: tool
    /// 调试接口按这个名字找本组件（videoProbe / state 里的 video* 字段）。
    objectName: "videoPreviewTool"

    /// 要播放的视频绝对路径；空串表示没选中视频。
    property string currentPath: ""

    /// DEV ONLY：忘掉这个字段就没人能静默验证播放。C++ 侧把计数 +1 触发一次 play()
    /// （QML 声明的函数没有可靠的 QMetaObject 入口，用属性变化驱动更稳）。
    property int probePlayTick: 0

    /// 失败原因；非空时视频区退回首帧 + 原因。
    property string playbackError: ""

    readonly property string sourceUrl: currentPath.length > 0 ? tool.fileUrl(currentPath) : ""
    readonly property string statusText: {
        switch (videoPlayer.mediaStatus) {
        case MediaPlayer.NoMedia: return "noMedia"
        case MediaPlayer.LoadingMedia: return "loading"
        case MediaPlayer.LoadedMedia: return "loaded"
        case MediaPlayer.StalledMedia: return "stalled"
        case MediaPlayer.BufferingMedia: return "buffering"
        case MediaPlayer.BufferedMedia: return "buffered"
        case MediaPlayer.EndOfMedia: return "ended"
        case MediaPlayer.InvalidMedia: return "invalid"
        }
        return "unknown"
    }
    readonly property string playbackStateText: playing ? "playing" : (paused ? "paused" : "stopped")
    readonly property bool playing: videoPlayer.playbackState === MediaPlayer.PlayingState
    readonly property bool paused: videoPlayer.playbackState === MediaPlayer.PausedState
    readonly property int durationMs: videoPlayer.duration
    readonly property int positionMs: videoPlayer.position
    // Qt 6 里静音状态归 AudioOutput 管（QMediaPlayer::muted 是 Qt5 的遗留，取值可能是
    // undefined，绑定到 bool 会刷警告）。整条链路统一走 AudioOutput。
    readonly property bool muted: videoAudio.muted
    readonly property string timeText: tool.formatTime(videoPlayer.position)
                                        + " / " + tool.formatTime(videoPlayer.duration)

    /// 逐段编码：文件名里的空格与 # 直接拼进 URL 会被当成片段/锚点；
    /// 盘符里的冒号必须原样留着，否则 file:///D%3A/... 不是合法的本地 URL。
    function fileUrl(path) {
        const segments = path.replace(/\\/g, "/").split("/")
        return "file:///" + segments.map(function (segment, index) {
            return (index === 0 && segment.length === 2 && segment.charAt(1) === ":")
                   ? segment : encodeURIComponent(segment)
        }).join("/")
    }

    function formatTime(ms) {
        const total = Math.max(0, Math.round(Number(ms) / 1000))
        const minutes = Math.floor(total / 60)
        const seconds = total % 60
        return minutes + ":" + (seconds < 10 ? "0" : "") + seconds
    }

    function play() {
        if (tool.sourceUrl.length === 0) {
            return
        }
        tool.playbackError = ""
        videoPlayer.play()
    }

    function pause() {
        videoPlayer.pause()
    }

    function togglePlay() {
        if (tool.playing) {
            pause()
        } else {
            play()
        }
    }

    function seekTo(position) {
        if (videoPlayer.seekable) {
            videoPlayer.setPosition(Math.max(0, Math.min(videoPlayer.duration, Number(position))))
        }
    }

    /// DEV ONLY：videoProbe 的采样结果（C++ 侧读这些属性组成回包）。
    function probeSample() {
        return ({
            "source": tool.sourceUrl,
            "path": tool.currentPath,
            "mediaStatus": tool.statusText,
            "playbackState": tool.playbackStateText,
            "duration": tool.durationMs,
            "position": tool.positionMs,
            "muted": tool.muted,
            "error": tool.playbackError
        })
    }

    MediaPlayer {
        id: videoPlayer
        source: tool.sourceUrl
        // Qt 6：VideoOutput 没有可写的 source（那是 Qt5 的写法），挂接方向反过来——
        // 播放器把画面推给它。VideoOutput 只暴露只读的 videoSink，所以只能这样接。
        videoOutput: videoOutput
        // 预览面板的语义是"看这个文件"：选中视频就开始播，用户按暂停才停。
        autoPlay: true

        audioOutput: AudioOutput {
            id: videoAudio
            volume: 0.8
        }

        onSourceChanged: tool.playbackError = ""
        onErrorOccurred: function (error, errorString) {
            if (error === MediaPlayer.NoError) {
                return
            }
            tool.playbackError = (errorString && errorString.length > 0)
                                 ? errorString : qsTr("视频无法播放")
        }
        onMediaStatusChanged: {
            if (mediaStatus === MediaPlayer.InvalidMedia && tool.playbackError.length === 0) {
                tool.playbackError = qsTr("无法读取视频（缺少解码器或文件已损坏）")
            }
        }
    }

    /// 隐藏即停：组件被切走、分段被折叠、面板收起都会走到这里。
    onVisibleChanged: if (!visible) videoPlayer.pause()
    /// 换到空路径（取消选中）时停；换到另一个视频不需要手工暂停——
    /// source 变了 autoPlay 会自己接着播，这里多一次 pause 会把自动播放顶掉。
    onCurrentPathChanged: if (tool.currentPath.length === 0) videoPlayer.pause()
    onProbePlayTickChanged: if (probePlayTick > 0) tool.play()

    VideoOutput {
        id: videoOutput
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.bottom: controlBar.top
        fillMode: VideoOutput.PreserveAspectFit
        visible: tool.playbackError.length === 0
    }

    /// 失败兜底：退回 ffmpeg 首帧 + 原因，用户至少知道是哪个文件、为什么放不了。
    Column {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.bottom: controlBar.top
        spacing: 4
        visible: tool.playbackError.length > 0

        Image {
            anchors.horizontalCenter: parent.horizontalCenter
            width: Math.min(240, parent.width - 16)
            height: Math.max(64, Math.min(150, parent.height - 20))
            fillMode: Image.PreserveAspectFit
            asynchronous: true
            cache: false
            sourceSize.width: 480
            sourceSize.height: 270
            source: tool.currentPath.length > 0 && videoFramesEnabled
                    ? "image://videoframe/" + encodeURIComponent(tool.currentPath) : ""
        }
        Label {
            width: parent.width
            horizontalAlignment: Text.AlignHCenter
            text: tool.playbackError
            font.pixelSize: 10
            color: "#e9a23b"
            wrapMode: Text.Wrap
        }
    }

    /// 设置项关掉"视频帧"时连兜底首帧也不请求（省一次 ffmpeg 进程）。
    /// 设置项可能还没读出来（初值 undefined），用 === true 收口，避免 "assign undefined to bool"。
    readonly property bool videoFramesEnabled: typeof SettingsStore !== "undefined"
                                               && SettingsStore.videoFrames === true

    RowLayout {
        id: controlBar
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: 28
        spacing: 4

        IconButton {
            iconName: tool.playing ? "pause" : "play"
            size: 22
            iconSize: 12
            toolTip: tool.playing ? qsTr("暂停") : qsTr("播放")
            focusPolicy: Qt.NoFocus
            onClicked: tool.togglePlay()
        }

        Slider {
            id: seekSlider
            Layout.fillWidth: true
            implicitHeight: 22
            from: 0
            to: Math.max(1, tool.durationMs)
            // 拖动期间关掉"跟随播放位置"的绑定，否则 position 会把滑块拉回去；松手后自动对齐。
            Binding on value {
                when: !seekSlider.pressed
                value: tool.positionMs
                restoreMode: Binding.RestoreNone
            }
            onMoved: tool.seekTo(value)
        }

        Label {
            text: tool.timeText
            font.pixelSize: 10
            color: "#a8aeb4"
        }

        IconButton {
            iconName: (videoAudio.muted || videoAudio.volume <= 0) ? "mute" : "volume"
            size: 22
            iconSize: 12
            toolTip: videoAudio.muted ? qsTr("取消静音") : qsTr("静音")
            focusPolicy: Qt.NoFocus
            onClicked: videoAudio.muted = !videoAudio.muted
        }

        Slider {
            Layout.preferredWidth: 54
            implicitHeight: 22
            from: 0
            to: 1
            value: videoAudio.volume
            onMoved: {
                videoAudio.volume = value
                if (value > 0) {
                    videoAudio.muted = false
                }
            }
        }
    }
}
