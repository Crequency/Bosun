#pragma once

#include <QObject>
#include <QVariantList>
#include <QtQml/qqmlregistration.h>

/// 提供左侧导航区需要的「常用位置」和「驱动器」列表。
class SystemPlaces : public QObject
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QVariantList places READ places CONSTANT)
    Q_PROPERTY(QVariantList drives READ drives CONSTANT)

public:
    explicit SystemPlaces(QObject *parent = nullptr);

    QVariantList places() const;
    QVariantList drives() const;
};
