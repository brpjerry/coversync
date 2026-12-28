// Momentum for two-finger scrolling: Qt WebEngine has none on Linux, so the page would stop dead when the
// fingers lift. This carries the scroll on from the speed it had, slowing down, once per frame the window shows.
//
// Qt WebEngine scrolls by QWheelEvent::angleDelta (2 angle units are 1 px, with 3 scroll lines) and ignores
// pixelDelta, so the speeds in here are in angle units per second.
//
// A trackpad smoother (the Magic Trackpad plugin for Hyprland) shows the fingers' path late, and on lift sends
// what it still held as one last report: about 45 ms of movement, ten times a normal report. Scrolled as it
// comes, that is a jump of one frame; counted into the speed, it starts the coast twice too fast. So a report
// that large is held back for a moment. If the lift follows, its distance isn't scrolled: it only tells how
// fast the fingers were at the very end, which the coast eases towards from the speed that was on screen.
// Otherwise it's scrolled after all.
//
// COVERSYNC_MOMENTUM=0 in the environment turns it off: the page stops when the fingers lift.
#pragma once

#include "coversync-desktop-linux/src/ffi.cxx.h"

#include <QtCore/QElapsedTimer>
#include <QtCore/QObject>
#include <QtCore/QPoint>
#include <QtCore/QPointF>

#include <vector>

class QPointingDevice;
class QQuickWindow;

// The arithmetic is in src/momentum.rs, where it is tested; this watches the window's wheel events and sends
// the coast's.
class Momentum : public QObject {
public:
    // Watches `window`'s wheel events, and sends it the coast's.
    explicit Momentum(QQuickWindow *window);

    // Whether the environment leaves momentum on.
    static bool enabled();

protected:
    bool eventFilter(QObject *object, QEvent *event) override;

private:
    double seconds() const { return m_clock.nsecsElapsed() / 1e9; }
    void releaseHeld();
    bool startCoast(double now);
    void send(int dx, int dy, Qt::ScrollPhase phase);
    void stop();
    void forget();
    void tick();

    QQuickWindow *m_window;
    QElapsedTimer m_clock;

    // The gesture under way: its movements, and the last one's details, which the coast's events copy.
    std::vector<Sample> m_samples;
    QPointF m_position;
    QPointF m_globalPosition;
    Qt::MouseButtons m_buttons;
    Qt::KeyboardModifiers m_modifiers;
    bool m_inverted = false;
    const QPointingDevice *m_device = nullptr;

    // A report held back in case it's a lift's last.
    QPoint m_held;
    bool m_holding = false;

    // The coast.
    CoastState m_coast { 0, 0, 0, 0, 0, 0 };
    double m_last = 0;
    bool m_coasting = false;
    bool m_begun = false;
    bool m_sending = false;
};
