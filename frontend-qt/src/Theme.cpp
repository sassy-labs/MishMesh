#include "Theme.hpp"

#ifdef Q_OS_MACOS
#include "MacWindow.hpp"
#endif

#include <QApplication>
#include <QAbstractItemView>
#include <QComboBox>
#include <QFont>
#include <QDir>
#include <QHash>
#include <QMenu>
#include <QPainter>
#include <QPainterPath>
#include <QPalette>
#include <QPixmap>
#include <QStyleFactory>
#include <QStyleHints>
#include <QStyledItemDelegate>
#include <QTemporaryDir>

#include <functional>
#include <typeinfo>

namespace theme {
namespace {

// The theme's colours for one appearance.
struct Colors
{
    QColor window;       // panels and the toolbar
    QColor surface;      // fields, buttons, menus
    QColor surfaceHover; // a field or button under the pointer
    QColor border;       // hairlines
    QColor borderStrong; // checkbox outlines
    QColor text;
    QColor secondary;    // labels, placeholders
    QColor disabled;
    QColor hover;        // flat buttons and rows under the pointer
    QColor pressed;
    QColor scroll;       // scroll bar handles
    QColor accent;
};

Colors colors(bool dark, const QColor& accent)
{
    if (dark)
        return {QColor(0x25, 0x25, 0x24), QColor(0x30, 0x30, 0x2e), QColor(0x38, 0x38, 0x36),
                QColor(0x3b, 0x3b, 0x39), QColor(0x5a, 0x5a, 0x56), QColor(0xed, 0xed, 0xeb),
                QColor(0x9d, 0x9c, 0x96), QColor(0x6c, 0x6b, 0x67), QColor(255, 255, 255, 16),
                QColor(255, 255, 255, 28), QColor(255, 255, 255, 60), accent};
    return {QColor(0xf9, 0xf9, 0xf7), QColor(0xff, 0xff, 0xff), QColor(0xf3, 0xf3, 0xf1),
            QColor(0xe4, 0xe4, 0xe0), QColor(0xc4, 0xc4, 0xbf), QColor(0x1e, 0x1e, 0x1c),
            QColor(0x76, 0x75, 0x70), QColor(0xab, 0xaa, 0xa5), QColor(0, 0, 0, 13),
            QColor(0, 0, 0, 24), QColor(0, 0, 0, 56), accent};
}

QPalette palette(const Colors& c)
{
    QPalette p;
    const auto both = [&p](QPalette::ColorRole role, const QColor& color) {
        p.setColor(QPalette::Active, role, color);
        p.setColor(QPalette::Inactive, role, color);
    };
    both(QPalette::Window, c.window);
    both(QPalette::WindowText, c.text);
    both(QPalette::Base, c.surface);
    both(QPalette::AlternateBase, c.surfaceHover);
    both(QPalette::Text, c.text);
    both(QPalette::Button, c.surface);
    both(QPalette::ButtonText, c.text);
    both(QPalette::BrightText, Qt::white);
    both(QPalette::Highlight, c.accent);
    both(QPalette::Accent, c.accent);
    both(QPalette::HighlightedText, Qt::white);
    both(QPalette::PlaceholderText, c.secondary);
    both(QPalette::ToolTipBase, c.surface);
    both(QPalette::ToolTipText, c.text);
    both(QPalette::Link, c.accent);
    both(QPalette::Light, c.surface);
    both(QPalette::Midlight, c.surfaceHover);
    both(QPalette::Mid, c.border);
    both(QPalette::Dark, c.borderStrong);
    both(QPalette::Shadow, QColor(0, 0, 0, 60));
    for (const QPalette::ColorRole role : {QPalette::Window, QPalette::Base, QPalette::Button, QPalette::Mid,
                                           QPalette::Dark, QPalette::Highlight})
        p.setColor(QPalette::Disabled, role, p.color(QPalette::Active, role));
    for (const QPalette::ColorRole role : {QPalette::WindowText, QPalette::Text, QPalette::ButtonText,
                                           QPalette::PlaceholderText})
        p.setColor(QPalette::Disabled, role, c.disabled);
    return p;
}

// The stylesheet's few glyphs (chevrons, check marks), painted into PNGs at 1× and 2× since
// stylesheets take images only from files; the files live as long as the app.
// `shape` is drawn on a 12-point square, scaled to `size` points: the size the stylesheet shows
// it at, so it's never resampled.
QString glyph(const QString& name, const QColor& color, const std::function<void(QPainterPath&)>& shape,
              int size = 12)
{
    static QTemporaryDir directory;
    const QString path = directory.filePath(
        QStringLiteral("%1-%2-%3.png").arg(name, color.name(QColor::HexArgb).mid(1)).arg(size));
    for (const int scale : {1, 2, 3}) {
        QPixmap pixmap(QSize(size, size) * scale);
        pixmap.fill(Qt::transparent);
        QPainter painter(&pixmap);
        painter.setRenderHint(QPainter::Antialiasing);
        painter.scale(scale * size / 12.0, scale * size / 12.0);
        QPainterPath outline;
        shape(outline);
        painter.setPen(QPen(color, 1.6, Qt::SolidLine, Qt::RoundCap, Qt::RoundJoin));
        painter.drawPath(outline);
        painter.end();
        QString file = path;
        if (scale > 1)
            file.insert(file.lastIndexOf(u'.'), QStringLiteral("@%1x").arg(scale));
        pixmap.save(file);
    }
    return path;
}

QString rgba(const QColor& color)
{
    return QStringLiteral("rgba(%1, %2, %3, %4)")
        .arg(color.red())
        .arg(color.green())
        .arg(color.blue())
        .arg(color.alphaF(), 0, 'f', 3);
}

QString styleSheet(const Colors& c, bool dark)
{
    const QColor chevronColor = dark ? QColor(0xb4, 0xb3, 0xad) : QColor(0x5f, 0x5e, 0x5a);
    const auto down = [](QPainterPath& p) {
        p.moveTo(3, 4.5);
        p.lineTo(6, 7.5);
        p.lineTo(9, 4.5);
    };
    const auto right = [](QPainterPath& p) {
        p.moveTo(4.5, 3);
        p.lineTo(7.5, 6);
        p.lineTo(4.5, 9);
    };
    // A small triangle in a button's bottom right corner: holding it opens a menu.
    const auto corner = [](QPainterPath& p) {
        p.moveTo(10, 6);
        p.lineTo(10, 10);
        p.lineTo(6, 10);
        p.closeSubpath();
    };
    const auto check = [](QPainterPath& p) {
        p.moveTo(2.8, 6.3);
        p.lineTo(5, 8.5);
        p.lineTo(9.2, 3.8);
    };
    QColor accentSoft = c.accent;
    accentSoft.setAlphaF(dark ? 0.32f : 0.20f);
    const QHash<QString, QString> tokens{
        {QStringLiteral("window"), c.window.name()},
        {QStringLiteral("surface"), c.surface.name()},
        {QStringLiteral("surfaceHover"), c.surfaceHover.name()},
        {QStringLiteral("border"), c.border.name()},
        {QStringLiteral("borderStrong"), c.borderStrong.name()},
        {QStringLiteral("text"), c.text.name()},
        {QStringLiteral("secondary"), c.secondary.name()},
        {QStringLiteral("disabled"), c.disabled.name()},
        {QStringLiteral("hover"), rgba(c.hover)},
        {QStringLiteral("pressed"), rgba(c.pressed)},
        {QStringLiteral("scroll"), rgba(c.scroll)},
        {QStringLiteral("accent"), c.accent.name()},
        {QStringLiteral("accentSoft"), rgba(accentSoft)},
        {QStringLiteral("panelFont"), QString::number(points(12))},
        {QStringLiteral("chevron"), glyph(QStringLiteral("chevron-down"), chevronColor, down)},
        // Buttons' menu arrows are shown at 10 points.
        {QStringLiteral("arrow"), glyph(QStringLiteral("chevron-down"), chevronColor, down, 10)},
        {QStringLiteral("corner"), glyph(QStringLiteral("corner"), chevronColor, corner, 8)},
        {QStringLiteral("chevronRight"), glyph(QStringLiteral("chevron-right"), chevronColor, right)},
        {QStringLiteral("check"), glyph(QStringLiteral("check"), Qt::white, check)},
        {QStringLiteral("menuCheck"), glyph(QStringLiteral("check"), c.text, check)},
        {QStringLiteral("menuCheckSelected"), glyph(QStringLiteral("check"), Qt::white, check)},
        {QStringLiteral("menuRight"), glyph(QStringLiteral("chevron-right"), c.text, right)},
    };
    QString sheet = QStringLiteral(R"(
OutlinerPanel, OutlinerPanel *, PropertiesPanel, PropertiesPanel *, #BottomPanel, #BottomPanel * { font-size: $panelFont$pt; }
QMainWindow::separator { background: $border$; width: 1px; height: 1px; }
QSplitter::handle { background: $border$; }
QSplitter#ViewportDivider::handle { background: #141413; }
QSplitter#ViewportDivider::handle:hover, QSplitter#ViewportDivider::handle:pressed { background: $accent$; }

QToolBar { background: $window$; border: none; border-bottom: 1px solid $border$; spacing: 4px; }
QToolBar QToolButton { background: transparent; border: none; border-radius: 7px; padding: 6px; }
QToolBar QToolButton:hover { background: $hover$; }
QToolBar QToolButton:pressed, QToolBar QToolButton:checked { background: $pressed$; }

QToolTip { color: $text$; background: $surface$; border: 1px solid $border$; border-radius: 6px; padding: 3px 6px; }

QPushButton { color: $text$; background: $surface$; border: 1px solid $border$; border-radius: 7px;
    padding: 4px 12px; min-height: 16px; }
QPushButton:hover { background: $surfaceHover$; }
QPushButton:pressed { background: $pressed$; }
QPushButton:default { color: white; background: $accent$; border-color: $accent$; }
QPushButton::menu-indicator { image: url($arrow$); subcontrol-origin: padding; subcontrol-position: right center;
    right: 6px; width: 10px; height: 10px; }
QPushButton:disabled { color: $disabled$; background: transparent; }

QToolButton { color: $text$; background: transparent; border: none; border-radius: 6px; padding: 3px; }
QToolButton:hover { background: $hover$; }
QToolButton:pressed, QToolButton:checked { background: $pressed$; }
QToolButton[popupMode="2"] { padding-right: 16px; }
QToolButton[popupMode="1"], QToolBar QToolButton[popupMode="1"] { padding-right: 16px; }
/* The menu arrow's own part has no background in any state, or macOS draws its bezel there on
   hover. */
QToolButton::menu-button, QToolButton::menu-button:hover, QToolButton::menu-button:pressed,
QToolButton::menu-button:open { border: none; background: transparent; width: 14px; }
QToolButton::menu-arrow, QToolButton::menu-arrow:open { image: url($arrow$); width: 10px; height: 10px; }
QToolButton::menu-indicator, QToolButton::menu-indicator:pressed, QToolButton::menu-indicator:open {
    background: transparent; border: none; }
QToolButton::menu-indicator { image: url($arrow$); subcontrol-origin: padding; subcontrol-position: right center;
    right: 3px; width: 10px; height: 10px; }

/* The tool shelf floats over the views (ToolShelf): see-through, its buttons one square size with
   their icons centred, a menu shown by a corner triangle rather than an arrow beside the icon. */
QToolBar#ToolShelf { background: transparent; border: none; spacing: 1px; padding: 0; }
QToolBar#ToolShelf::separator { background: $border$; height: 1px; margin: 3px 7px; }
QToolBar#ToolShelf QToolButton, QToolBar#ToolShelf QToolButton[popupMode="1"],
QToolBar#ToolShelf QToolButton[popupMode="2"] { padding: 0; border-radius: 7px;
    min-width: 30px; max-width: 30px; min-height: 30px; max-height: 30px; }
QToolBar#ToolShelf QToolButton:checked { background: $accentSoft$; }
QToolBar#ToolShelf QToolButton::menu-indicator { image: url($corner$); subcontrol-origin: border;
    subcontrol-position: bottom right; right: 1px; bottom: 1px; width: 8px; height: 8px; }

QComboBox { color: $text$; background: $surface$; border: 1px solid $border$; border-radius: 6px;
    padding: 2px 22px 2px 8px; min-height: 18px; combobox-popup: 0; }
QComboBox:hover { background: $surfaceHover$; }
QComboBox:on { border-color: $accent$; }
QComboBox:disabled { color: $disabled$; background: transparent; }
QComboBox::drop-down { subcontrol-origin: padding; subcontrol-position: center right; width: 20px; border: none; }
QComboBox::down-arrow { image: url($chevron$); width: 12px; height: 12px; }
QComboBoxPrivateContainer { background: transparent; border: none; }
QComboBox QAbstractItemView { color: $text$; background: $surface$; border: 1px solid $border$; border-radius: 8px;
    padding: 4px; outline: 0; }
QComboBox QAbstractItemView::item { min-height: 22px; padding: 2px 6px; border-radius: 5px; color: $text$; }
QComboBox QAbstractItemView::item:hover, QComboBox QAbstractItemView::item:selected { background: $accent$; color: white; }

QLineEdit, QAbstractSpinBox, QPlainTextEdit, QTextEdit { color: $text$; background: $surface$; border: 1px solid $border$;
    border-radius: 6px; padding: 2px 6px; selection-background-color: $accentSoft$; selection-color: $text$; }
QLineEdit, QAbstractSpinBox { min-height: 18px; }
QLineEdit:focus, QAbstractSpinBox:focus, QPlainTextEdit:focus, QTextEdit:focus { border-color: $accent$; }
QLineEdit:disabled, QAbstractSpinBox:disabled { color: $disabled$; background: transparent; }
QLineEdit[readOnly="true"] { background: transparent; }
QLineEdit[search="true"] { background: $hover$; border-color: transparent; border-radius: 7px; padding: 3px 6px; }
QLineEdit[search="true"]:focus { background: $surface$; border-color: $accent$; }
QAbstractSpinBox::up-button, QAbstractSpinBox::down-button { width: 0; border: none; }

QCheckBox { spacing: 6px; }
QCheckBox::indicator, QAbstractItemView::indicator { width: 14px; height: 14px; border: 1px solid $borderStrong$;
    border-radius: 4px; background: $surface$; }
QCheckBox::indicator:checked, QAbstractItemView::indicator:checked { background: $accent$; border-color: $accent$;
    image: url($check$); }
QCheckBox::indicator:disabled { background: transparent; border-color: $border$; }
QRadioButton { spacing: 6px; }
QRadioButton::indicator { width: 14px; height: 14px; border: 1px solid $borderStrong$; border-radius: 8px;
    background: $surface$; }
QRadioButton::indicator:checked { width: 8px; height: 8px; border: 4px solid $accent$; background: white; }

QTreeView, QListView, QTableView { background: transparent; border: none; outline: 0;
    selection-background-color: $accentSoft$; selection-color: $text$; }
QTreeView { show-decoration-selected: 0; }
QTreeView::item { min-height: 22px; border-top-right-radius: 5px; border-bottom-right-radius: 5px; }
QTreeView::item:hover, QListView::item:hover { background: $hover$; }
QTreeView::item:selected, QListView::item:selected { background: $accentSoft$; color: $text$; }
QListView::item { border-radius: 6px; }
/* The branch area is painted here alone, a square cell per indentation level so a hovered or
   selected row's cells join up; the view's own decoration fill painted it a second time, in a
   different colour, beside the arrows. */
QTreeView::branch { background: transparent; border: none; }
QTreeView::branch:hover { background: $hover$; }
QTreeView::branch:selected { background: $accentSoft$; }
/* The outliner paints its rows' hover and selection itself, as one strip. */
OutlinerPanel QTreeView::item, OutlinerPanel QTreeView::item:hover, OutlinerPanel QTreeView::item:selected,
OutlinerPanel QTreeView::branch, OutlinerPanel QTreeView::branch:hover, OutlinerPanel QTreeView::branch:selected {
    background: transparent; }
QTreeView::branch:closed:has-children { image: url($chevronRight$); }
QTreeView::branch:open:has-children { image: url($chevron$); }
QHeaderView::section { color: $secondary$; background: transparent; border: none; border-bottom: 1px solid $border$;
    padding: 3px 6px; }

QScrollBar:vertical { background: transparent; width: 10px; margin: 0; }
QScrollBar:horizontal { background: transparent; height: 10px; margin: 0; }
QScrollBar::handle { background: $scroll$; border-radius: 3px; }
QScrollBar::handle:vertical { min-height: 28px; margin: 2px 2px 2px 3px; }
QScrollBar::handle:horizontal { min-width: 28px; margin: 3px 2px 2px 2px; }
QScrollBar::add-line, QScrollBar::sub-line { width: 0; height: 0; border: none; background: none; }
QScrollBar::add-page, QScrollBar::sub-page { background: none; }

QMenu { color: $text$; background: $surface$; border: 1px solid $border$; border-radius: 8px; padding: 4px; }
QMenu::item { padding: 4px 22px 4px 8px; border-radius: 5px; background: transparent; }
QMenu::item:selected { background: $accent$; color: white; }
QMenu::item:disabled { color: $disabled$; background: transparent; }
QMenu::separator { height: 1px; background: $border$; margin: 4px 6px; }
QMenu::icon { padding-left: 6px; }
QMenu::indicator { width: 12px; height: 12px; padding-left: 6px; }
QMenu::indicator:checked { image: url($menuCheck$); }
QMenu::indicator:checked:selected { image: url($menuCheckSelected$); }
QMenu::right-arrow { image: url($menuRight$); width: 12px; height: 12px; padding-right: 4px; }

QSlider::groove:horizontal { height: 4px; background: $pressed$; border-radius: 2px; }
QSlider::sub-page:horizontal { background: $accent$; border-radius: 2px; }
QSlider::handle:horizontal { width: 14px; height: 14px; margin: -5px 0; border-radius: 7px; background: white;
    border: 1px solid $borderStrong$; }

QGroupBox { border: 1px solid $border$; border-radius: 8px; margin-top: 14px; padding: 8px; }
QGroupBox::title { subcontrol-origin: margin; left: 8px; padding: 0 4px; color: $secondary$; }
QTabWidget::pane { border: 1px solid $border$; border-radius: 8px; }
QTabBar::tab { color: $secondary$; background: transparent; border: none; border-radius: 6px; padding: 4px 10px; margin: 2px; }
QTabBar::tab:selected { color: $text$; background: $pressed$; }
QTabBar::tab:hover:!selected { background: $hover$; }
)");
    for (auto it = tokens.begin(); it != tokens.end(); ++it)
        sheet.replace(QLatin1Char('$') + it.key() + QLatin1Char('$'), it.value());
    return sheet;
}

// Item views' rows: an icon keeps its look in a selected row (an icon's selected mode tints it,
// which washes out previews and, on the soft fill of lists, symbols).
class ItemDelegate final : public QStyledItemDelegate
{
public:
    using QStyledItemDelegate::QStyledItemDelegate;

protected:
    void initStyleOption(QStyleOptionViewItem* option, const QModelIndex& index) const override
    {
        QStyledItemDelegate::initStyleOption(option, index);
        if (option->icon.isNull() || !(option->state & QStyle::State_Selected))
            return;
        const QWidget* view = option->widget;
        const qreal ratio = view ? view->devicePixelRatioF() : 2.0;
        const QPixmap pixmap = option->icon.pixmap(option->decorationSize, ratio, QIcon::Normal);
        QIcon icon;
        icon.addPixmap(pixmap, QIcon::Normal);
        icon.addPixmap(pixmap, QIcon::Selected);
        option->icon = icon;
    }
};

// Rounded popups: menus and the lists combo boxes drop down draw their own rounded background on
// a transparent window (macOS shades the window by its painted shape). Item views get the
// delegate above, which also makes combo boxes' lists follow the stylesheet's item rules and
// icon sizes.
class Polisher final : public QObject
{
public:
    using QObject::QObject;

protected:
    bool eventFilter(QObject* watched, QEvent* event) override
    {
        if (event->type() != QEvent::Polish)
            return false;
        auto* widget = qobject_cast<QWidget*>(watched);
        if (!widget)
            return false;
        if (qobject_cast<QMenu*>(widget) || widget->inherits("QComboBoxPrivateContainer")) {
            widget->setAttribute(Qt::WA_TranslucentBackground);
            widget->setWindowFlag(Qt::FramelessWindowHint);
        } else if (auto* combo = qobject_cast<QComboBox*>(widget)) {
            if (!dynamic_cast<ItemDelegate*>(combo->itemDelegate()))
                combo->setItemDelegate(new ItemDelegate(combo));
        } else if (auto* view = qobject_cast<QAbstractItemView*>(widget);
                   view && view->itemDelegate()
                   && typeid(*view->itemDelegate()) == typeid(QStyledItemDelegate)) {
            view->setItemDelegate(new ItemDelegate(view));
        }
        return false;
    }
};

} // namespace

void apply(QApplication& app)
{
    // The system's accent, as it is before the theme's palette replaces the platform's.
    // (Highlight is macOS's paler text-selection colour.)
    const QColor accent = app.palette().color(QPalette::Active, QPalette::Accent);
    app.setStyle(QStyleFactory::create(QStringLiteral("Fusion")));
#ifndef Q_OS_MACOS
    // macOS's 13 px body text, which the layout is drawn for, rather than the platform's (Windows:
    // Segoe UI at 9 pt, 12 px).
    QFont font = QApplication::font();
    font.setPointSizeF(points(13));
    QApplication::setFont(font);
#endif
    // MISHMESH_APPEARANCE=dark (or light) overrides the system's, for checking the UI from scripts.
    if (const QString appearance = qEnvironmentVariable("MISHMESH_APPEARANCE"); !appearance.isEmpty())
        QGuiApplication::styleHints()->setColorScheme(appearance == u"dark" ? Qt::ColorScheme::Dark : Qt::ColorScheme::Light);
    const auto update = [&app, accent] {
        const bool dark = QGuiApplication::styleHints()->colorScheme() == Qt::ColorScheme::Dark;
#ifdef Q_OS_MACOS
        // The accent as it is now: it can change while the app runs.
        const QColor current = macwindow::systemAccent();
        const Colors c = colors(dark, current.isValid() ? current : accent);
#else
        const Colors c = colors(dark, accent);
#endif
        app.setPalette(palette(c));
        app.setStyleSheet(styleSheet(c, dark));
    };
    update();
    QObject::connect(QGuiApplication::styleHints(), &QStyleHints::colorSchemeChanged, &app, update);
#ifdef Q_OS_MACOS
    macwindow::onSystemColorsChanged(&app, update);
#endif
    app.installEventFilter(new Polisher(&app));
}

} // namespace theme
