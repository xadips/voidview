slint::slint! {
#[edition = "1.19"]
    export component ThumbnailGridHarness inherits Window {
        width: 480px;
        height: 320px;
        in property <image> artwork;
        in-out property <length> scroll: 0px;
        Rectangle {
            width: parent.width;
            height: parent.height;
            clip: true;
            for _[i] in 72: Rectangle {
                x: Math.mod(i, 4) * 120px;
                y: Math.floor(i / 4) * 100px - root.scroll;
                width: 116px;
                height: 96px;
                background: Math.mod(i, 3) == 0 ? #304050 : #705030;
                Image {
                    source: root.artwork;
                    x: 8px; y: 8px;
                    width: 80px; height: 80px;
                }
            }
        }
    }
}
