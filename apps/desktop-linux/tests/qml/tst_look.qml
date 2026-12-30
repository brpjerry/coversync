// The window's style and its tooltip.
import QtQuick
import QtTest
import "../../src"

Item {
    id: root

    width: 800
    height: 600

    Look {
        id: uiLook
    }
    PageTooltip {
        id: tip

        look: uiLook
    }

    TestCase {
        name: "Look"
        when: windowShown

        // Bugs caught: 0, False positives: 0
        function test_font_is_the_web_uis() {
            compare(uiLook.family, "Inter");
        }

        // Bugs caught: 0, False positives: 0
        function test_theme_is_the_one_picked() {
            uiLook.dark = false;
            compare(uiLook.page, "#f5f5f7");
            verify(uiLook.shadows && uiLook.maxRadius > 100);
            // Dark on a light desktop, too.
            uiLook.theme = "oled";
            compare(uiLook.page, "#000000");
            verify(!uiLook.shadows);
            compare(tip.radius, 4);
            uiLook.theme = "default";
            compare(uiLook.page, "#f5f5f7");
        }

        // Bugs caught: 0, False positives: 0
        function test_tooltip_stays_in_the_window() {
            tip.show("Short", 100, 100);
            verify(tip.visible);
            compare(tip.x, 112);
            verify(tip.y > 100);

            tip.show("word ".repeat(2000), 795, 595);
            verify(tip.x >= 0 && tip.x + tip.width <= root.width);
            verify(tip.y >= 0 && tip.y + tip.height <= root.height);

            // A page that takes its title away takes the tooltip with it.
            tip.show("", 100, 100);
            verify(!tip.visible);
        }
    }
}
